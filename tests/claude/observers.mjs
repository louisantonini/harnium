import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {runInNewContext} from "node:vm";

function load(relPath) {
    const path = new URL(relPath, import.meta.url);
    let src = readFileSync(path, "utf8");
    if (src.includes("TURN_SNAPSHOT")) {
        src = src.replace("TURN_SNAPSHOT", readFileSync(new URL("../../src/harnesses/claude/bindings/conversation/turn.js", import.meta.url), "utf8"));
    }
    if (src.includes("QUEUE_SNAPSHOT")) {
        src = src.replace("QUEUE_SNAPSHOT", readFileSync(new URL("../../src/harnesses/claude/bindings/conversation/queue.js", import.meta.url), "utf8"));
    }
    return runInNewContext(`(${src})`, {setTimeout, clearTimeout});
}

const plain = v => JSON.parse(JSON.stringify(v));

// 1. Original queue + subagents observer overflow and error lifecycle checks.
for (const name of ["queue", "subagents"]) {
    const observe = load(`../../src/harnesses/claude/bindings/conversation/${name}_observe.js`);
    let value, count = 0, fail = false, synchronous = false;
    const source = {
        subscribe(listener) {
            if (synchronous) {
                fail = true;
                listener();
            }
            return () => { count++; };
        },
        getState() {
            if (fail) throw Error("unavailable");
            return {runningSubagents: value};
        },
        getCommandQueueSnapshot() {
            return [{value: String(this.getState().runningSubagents)}];
        },
    };
    const memoizedProps = {session: {}, store: source, messageQueue: source};
    const start = () => observe.call({container: {current: {memoizedProps}}});
    value = 0;
    const subscription = start();
    for (value = 1; value <= 128; value++) subscription.listener();
    assert.equal((await subscription.next()).error, "subscription queue overflow");
    assert.equal(count, 1);
    synchronous = true;
    assert.match(start().error, /invalid .*snapshot/);
    assert.equal(count, 2);
    synchronous = fail = false;
    const active = start();
    await active.next();
    const pending = active.next();
    fail = true;
    active.listener();
    assert.match((await pending).error, /invalid .*snapshot/);
    assert.equal(count, 3);
}

// 2. queue_observe.js fidelity: no collapsing on uuid/mode/priority/wait=false vs null, multiplicity, redaction.
{
    const queueObserve = load("../../src/harnesses/claude/bindings/conversation/queue_observe.js");
    const readQueue = load("../../src/harnesses/claude/bindings/conversation/queue.js");
    let unsubscribed = 0;
    let current = [
        {
            value: "same-text",
            preExpansionValue: "same-text",
            uuid: "u-1",
            agentId: "agent-main",
            mode: "prompt",
            priority: "next",
            wait: true,
            submittedAtMs: 100.5,
            sentAtMs: null,
            timestamp: "2026-12-20T00:00:00.000Z",
            origin: {kind: "channel", server: "slack", body: "SECRET_CHANNEL_BODY"},
            pastedContents: {p1: {content: "SECRET_PASTE"}},
            composerEnter: {},
            historyEntry: {display: "same-text"},
            promptSubmitted: {text: "same-text", under: {hooks: "SECRET_HOOK"}},
            extraUndocumented: "SECRET_EXTRA",
        },
        {
            value: "same-text",
            uuid: "u-2",
            mode: "prompt",
            priority: "next",
            wait: false,
        },
    ];
    const mq = {
        subscribe() { return () => { unsubscribed++; }; },
        getCommandQueueSnapshot() { return current; },
    };
    const obs = queueObserve.call({container: {current: {memoizedProps: {messageQueue: mq}}}});
    const snap = plain(await obs.next());
    assert.equal(snap.event, "snapshot");
    assert.equal(snap.messages.length, 2);
    assert.equal(snap.messages[0].uuid, "u-1");
    assert.equal(snap.messages[0].wait, true);
    assert.equal(snap.messages[0].submitted_at_ms, 100.5);
    assert.deepEqual(snap.messages[0].origin, {kind: "channel", server: "slack"});
    assert.equal(snap.messages[0].pasted_contents_count, 1);
    assert.equal(snap.messages[0].has_composer_enter, true);
    assert.equal(snap.messages[0].has_history_entry, true);
    assert.equal(snap.messages[0].has_prompt_submitted, true);
    assert.deepEqual(snap.messages[0].redacted_fields, [
        "composerEnter", "extraUndocumented", "historyEntry", "origin.body", "pastedContents", "promptSubmitted",
    ]);
    const serialized = JSON.stringify(snap);
    for (const secret of ["SECRET_CHANNEL_BODY", "SECRET_PASTE", "SECRET_HOOK", "SECRET_EXTRA"]) {
        assert.ok(!serialized.includes(secret), `leaked ${secret}`);
    }
    assert.equal(snap.messages[1].uuid, "u-2");
    assert.equal(snap.messages[1].wait, false);
    assert.deepEqual(snap.messages[1].redacted_fields, []);

    // readQueue produces the exact same messages projection.
    assert.deepEqual(plain(readQueue({messageQueue: mq})).messages, snap.messages);

    // Same text/wait on item 1, but uuid changed and item 2 wait changed from false -> undefined (null): MUST emit change!
    current = [
        {...current[0], uuid: "u-3"},
        {value: "same-text", uuid: "u-2", mode: "bash", priority: "now"},
    ];
    obs.listener();
    const ch1 = await obs.next();
    assert.equal(ch1.event, "change");
    assert.equal(ch1.messages[0].uuid, "u-3");
    assert.equal(ch1.messages[1].mode, "bash");
    assert.equal(ch1.messages[1].priority, "now");
    assert.equal(ch1.messages[1].wait, null);

    // Identical consecutive snapshot does not emit a duplicate.
    obs.listener();
    // Change only sentAtMs -> MUST emit change.
    current = current.map((x, i) => (i === 0 ? {...x, sentAtMs: 250.25} : x));
    obs.listener();
    const ch2 = await obs.next();
    assert.equal(ch2.event, "change");
    assert.equal(ch2.messages[0].sent_at_ms, 250.25);

    obs.close();
    assert.equal(unsubscribed, 1);
}

// 3. control.js observe(turn) and turn.js fidelity: no collapsing on stopWaitPending/externalLoading/generation.
{
    const control = load("../../src/harnesses/claude/bindings/conversation/control.js");
    const readTurn = load("../../src/harnesses/claude/bindings/conversation/turn.js");
    let snap = {
        isQueryActive: true,
        isLoading: true,
        isExternalLoading: false,
        stopWaitPending: false,
        isIdleCompacting: false,
        submitCount: 1,
        promptMarks: 1,
        lastQueryCompletionTime: 0,
        lastTurnStopTime: 0,
        lastTurnEnd: null,
        nextStep: null,
        envOnboardingOffered: false,
        abortController: {signal: {aborted: false}},
    };
    const guard = {generation: 1, isActive: true, isRunning: true, _status: "running"};
    let unsubCount = 0;
    let fail = false;
    const turn = {
        guard,
        subscribe() { return () => { unsubCount++; }; },
        getSnapshot() {
            if (fail) throw new Error("boom");
            return snap;
        },
    };
    const props = {promptMounted: true, toolProgress: {}, turn};
    const obs = control.call({container: {current: {memoizedProps: props}}}, {kind: "observe"});
    const ev0 = plain(await obs.next());
    assert.equal(ev0.event, "snapshot");
    assert.equal(ev0.query_active, true);
    assert.equal(ev0.loading, true);
    assert.equal(ev0.stop_wait_pending, false);
    assert.equal(ev0.external_loading, false);
    assert.equal(ev0.generation, 1);
    assert.equal(ev0.aborted, false);
    assert.equal(ev0.has_abort_controller, true);
    const {event: _drop, ...ev0Body} = ev0;
    assert.deepEqual(plain(readTurn(props)), ev0Body);

    // Flip stopWaitPending without changing isQueryActive/isLoading -> MUST emit change!
    snap = {...snap, stopWaitPending: true};
    obs.listener();
    const ev1 = await obs.next();
    assert.equal(ev1.event, "change");
    assert.equal(ev1.stop_wait_pending, true);

    // Flip isExternalLoading and guard.generation -> MUST emit change!
    snap = {...snap, isExternalLoading: true, abortController: {signal: {aborted: true}}, lastTurnEnd: {failure: "rate limit", errorKind: "rate_limit"}};
    guard.generation = 2;
    obs.listener();
    const ev2 = await obs.next();
    assert.equal(ev2.event, "change");
    assert.equal(ev2.external_loading, true);
    assert.equal(ev2.generation, 2);
    assert.equal(ev2.aborted, true);
    assert.deepEqual(plain(ev2.last_turn_end), {failure: "rate limit", errorKind: "rate_limit"});

    // Async failure closes cleanly with error.
    const pending = obs.next();
    fail = true;
    obs.listener();
    assert.equal((await pending).error, "invalid turn snapshot");
    assert.equal(unsubCount, 1);
}

// 4. turn_stream.js fidelity: tool_uses input/type/multiplicity, thinking secret exclusion, Map/Set preservation.
{
    const readTurnStream = load("../../src/harnesses/claude/bindings/conversation/turn_stream.js");
    const toolProgress = new Map([["toolu_1", {elapsedTimeSeconds: 1.5}]]);
    const promptsAwaitingModel = new Set(["msg-await-1"]);
    const props = {
        promptMounted: true,
        toolProgress: {},
        turn: {
            stream: {
                getSnapshot() {
                    return {
                        streamingToolUses: [
                            {index: 1, contentBlock: {type: "tool_use", id: "toolu_1", name: "Bash", input: {command: "ls"}}},
                            {index: 2, contentBlock: {type: "tool_use", id: "toolu_1", name: "Bash", input: {command: "pwd"}}, partialJson: "{\"command\":\"pwd\"}" },
                        ],
                        streamingThinking: {thinking: "SECRET_HIDDEN_REASONING", isStreaming: true, streamingEndedAt: null, signature: "SIG_SECRET"},
                        userInputOnProcessing: "run commands",
                        placeholderOrigin: {kind: "human", body: "SECRET_ORIGIN_BODY"},
                        followingPromptsOnProcessing: ["follow-up"],
                        placeholderWaitedInQueue: true,
                        toolProgress,
                        promptsAwaitingModel,
                        settledReply: [{type: "thinking", thinking: "SECRET_SETTLED_THINKING"}, {type: "text", text: "visible"}],
                    };
                },
            },
        },
    };
    const out = plain(readTurnStream(props));
    assert.equal(out.tool_uses.length, 2);
    assert.deepEqual(out.tool_uses[0], {
        index: 1, id: "toolu_1", name: "Bash", type: "tool_use", input: {command: "ls"}, extra: null,
    });
    assert.deepEqual(out.tool_uses[1], {
        index: 2, id: "toolu_1", name: "Bash", type: "tool_use", input: {command: "pwd"}, extra: {partialJson: "{\"command\":\"pwd\"}"},
    });
    assert.deepEqual(out.thinking, {
        streaming: true,
        streaming_ended_at: null,
        thinking_present: true,
        redacted_fields: ["signature", "thinking"],
    });
    assert.equal(out.user_input_on_processing, "run commands");
    assert.deepEqual(out.placeholder_origin, {kind: "human"});
    assert.deepEqual(out.following_prompts_on_processing, ["follow-up"]);
    assert.equal(out.placeholder_waited_in_queue, true);
    assert.deepEqual(out.tool_progress, [{tool_use_id: "toolu_1", progress: {elapsedTimeSeconds: 1.5}}]);
    assert.deepEqual(out.prompts_awaiting_model, ["msg-await-1"]);
    assert.deepEqual(out.settled_reply, [{type: "thinking"}, {type: "text", text: "visible"}]);
    assert.deepEqual(out.omitted_fields, ["placeholderOrigin.body", "settledReply.thinking"]);

    const serialized = JSON.stringify(out);
    for (const secret of ["SECRET_HIDDEN_REASONING", "SIG_SECRET", "SECRET_ORIGIN_BODY", "SECRET_SETTLED_THINKING"]) {
        assert.ok(!serialized.includes(secret), `leaked ${secret}`);
    }
}
