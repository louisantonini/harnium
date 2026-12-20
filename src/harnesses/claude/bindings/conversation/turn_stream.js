function readTurnStream(props) {
    if (!("promptMounted" in props) || !("toolProgress" in props) ||
        typeof props.turn?.stream?.getSnapshot !== "function") return null;
    let s;
    try { s = props.turn.stream.getSnapshot(); } catch { return null; }
    if (!s || typeof s !== "object" || Array.isArray(s) || !Array.isArray(s.streamingToolUses)) return null;

    const BAD = {};
    const opt = (v, t) => v == null ? null : (
        t === "s" ? typeof v === "string" :
        t === "b" ? typeof v === "boolean" :
        typeof v === "number" && Number.isFinite(v)
    ) ? v : BAD;
    const isMap = v => v instanceof Map || Object.prototype.toString.call(v) === "[object Map]";
    const isSet = v => v instanceof Set || Object.prototype.toString.call(v) === "[object Set]";
    const SECRET = /^(thinking|signature|system_?prompt|encrypted_?content|token|auth_?token|access_?token|refresh_?token|secret|client_?secret|password|credential|authorization|cookie|api_?key|x[-_]api[-_]key)$/i;

    const omitted = [];
    function clean(v, stripSecret, label, seen = new WeakSet(), depth = 0) {
        if (v == null || typeof v === "string" || typeof v === "boolean") return v ?? null;
        if (typeof v === "number") return Number.isFinite(v) ? v : null;
        if (typeof v === "function" || typeof v === "symbol" || depth >= 12 || seen.has(v)) {
            omitted.push(label);
            return null;
        }
        seen.add(v);
        if (Array.isArray(v)) return v.map(x => clean(x, stripSecret, label, seen, depth + 1));
        if (isSet(v)) return [...v].map(x => clean(x, stripSecret, label, seen, depth + 1));
        if (isMap(v)) return [...v.entries()].map(([k, val]) => [String(k), clean(val, stripSecret, label, seen, depth + 1)]);
        const out = {};
        for (const k of Object.keys(v)) {
            const val = v[k];
            if (val === undefined) continue;
            if ((stripSecret && SECRET.test(k)) || typeof val === "function" || typeof val === "symbol") {
                if (val !== null) omitted.push(`${label}.${k}`);
            } else {
                out[k] = clean(val, stripSecret, label, seen, depth + 1);
            }
        }
        return out;
    }

    const tool_uses = [];
    for (const entry of s.streamingToolUses) {
        const block = entry?.contentBlock;
        if (!entry || typeof entry !== "object" || Array.isArray(entry) ||
            !Number.isInteger(entry.index) || entry.index < 0 ||
            !block || typeof block !== "object" || Array.isArray(block) ||
            typeof block.id !== "string" || typeof block.name !== "string") return null;
        const type = opt(block.type, "s");
        if (type === BAD) return null;
        const extra = {};
        let hasExtra = false;
        for (const k of Object.keys(entry)) {
            if (k !== "index" && k !== "contentBlock" && entry[k] !== undefined) {
                extra[k] = clean(entry[k], true, `streamingToolUses.${k}`);
                hasExtra = true;
            }
        }
        for (const k of Object.keys(block)) {
            if (k !== "type" && k !== "id" && k !== "name" && k !== "input" && block[k] !== undefined) {
                extra[`block_${k}`] = clean(block[k], true, `streamingToolUses.contentBlock.${k}`);
                hasExtra = true;
            }
        }
        tool_uses.push({
            index: entry.index,
            id: block.id,
            name: block.name,
            type,
            input: block.input === undefined ? null : clean(block.input, true, "streamingToolUses.input"),
            extra: hasExtra ? extra : null,
        });
    }

    let thinking = null;
    if (s.streamingThinking != null) {
        const t = s.streamingThinking;
        if (typeof t !== "object" || Array.isArray(t) ||
            typeof t.thinking !== "string" || typeof t.isStreaming !== "boolean") return null;
        const streaming_ended_at = opt(t.streamingEndedAt, "n");
        if (streaming_ended_at === BAD) return null;
        const redacted_fields = ["thinking"];
        for (const k of Object.keys(t)) {
            if (k !== "thinking" && k !== "isStreaming" && k !== "streamingEndedAt" && t[k] !== undefined) {
                redacted_fields.push(k);
            }
        }
        thinking = {
            streaming: t.isStreaming,
            streaming_ended_at,
            thinking_present: t.thinking.length > 0,
            redacted_fields: redacted_fields.sort(),
        };
    }

    const user_input_on_processing = opt(s.userInputOnProcessing, "s");
    const placeholder_waited_in_queue = opt(s.placeholderWaitedInQueue, "b");
    if (user_input_on_processing === BAD || placeholder_waited_in_queue === BAD) return null;

    let placeholder_origin = null;
    if (s.placeholderOrigin != null) {
        if (typeof s.placeholderOrigin !== "object" || Array.isArray(s.placeholderOrigin)) return null;
        placeholder_origin = {};
        for (const k of Object.keys(s.placeholderOrigin)) {
            const v = s.placeholderOrigin[k];
            if (k === "body" || SECRET.test(k)) {
                if (v != null) omitted.push(`placeholderOrigin.${k}`);
            } else if (v === null || typeof v === "string" || typeof v === "boolean" ||
                (typeof v === "number" && Number.isFinite(v))) {
                placeholder_origin[k] = v;
            } else if (v !== undefined) {
                omitted.push(`placeholderOrigin.${k}`);
            }
        }
    }

    if (s.followingPromptsOnProcessing != null && !Array.isArray(s.followingPromptsOnProcessing)) return null;
    const following_prompts_on_processing = (s.followingPromptsOnProcessing ?? []).map(x =>
        clean(x, true, "followingPromptsOnProcessing")
    );

    const tool_progress = [];
    if (s.toolProgress != null) {
        const entries = isMap(s.toolProgress) ? s.toolProgress.entries()
            : (!Array.isArray(s.toolProgress) && typeof s.toolProgress === "object")
            ? Object.entries(s.toolProgress) : null;
        if (!entries) return null;
        for (const [k, v] of entries) {
            tool_progress.push({tool_use_id: String(k), progress: clean(v, true, "toolProgress")});
        }
    }

    let prompts_awaiting_model = [];
    if (s.promptsAwaitingModel != null) {
        if (!isSet(s.promptsAwaitingModel) && !Array.isArray(s.promptsAwaitingModel)) return null;
        prompts_awaiting_model = [...s.promptsAwaitingModel].map(x => clean(x, true, "promptsAwaitingModel"));
    }

    if (s.settledReply != null && !Array.isArray(s.settledReply)) return null;
    const settled_reply = (s.settledReply ?? []).map(x => clean(x, true, "settledReply"));

    const KNOWN = new Set([
        "streamingToolUses", "streamingThinking", "userInputOnProcessing", "placeholderOrigin",
        "followingPromptsOnProcessing", "placeholderWaitedInQueue", "toolProgress",
        "promptsAwaitingModel", "settledReply",
    ]);
    for (const k of Object.keys(s)) {
        if (!KNOWN.has(k) && s[k] !== undefined) omitted.push(k);
    }

    return {
        tool_uses, thinking, user_input_on_processing, placeholder_origin,
        following_prompts_on_processing, placeholder_waited_in_queue,
        tool_progress, prompts_awaiting_model, settled_reply,
        omitted_fields: [...new Set(omitted)].sort(),
    };
}
