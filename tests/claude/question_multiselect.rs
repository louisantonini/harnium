use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};
use tungstenite::{Message, accept};

fn temp_dir(prefix: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(format!("/tmp/{prefix}-{}-{n}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn write_fake_claude(dir: &Path, version: &str) {
    let script = dir.join("claude");
    fs::write(
        &script,
        format!("#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version} (Claude Code)'; exit 0; fi\nexit 99\n"),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
}

fn harnctl_bin() -> &'static str {
    env!("CARGO_BIN_EXE_harnctl")
}

fn run_harnctl(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(harnctl_bin())
        .arg("claude")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", dir)
        .env("HOME", dir)
        .env("TMPDIR", dir)
        .env("CLAUDE_CONFIG_DIR", dir)
        .output()
        .unwrap()
}

fn spawn_mock_inspector<F>(
    socket_path: &Path,
    revision: &str,
    pid: u64,
    handler: F,
) -> thread::JoinHandle<Vec<Value>>
where
    F: Fn(&Value, usize) -> Value + Send + 'static,
{
    let listener = UnixListener::bind(socket_path).unwrap();
    let rev = revision.to_owned();
    thread::spawn(move || {
        let mut received_inputs = Vec::new();
        let Ok((stream, _)) = listener.accept() else {
            return received_inputs;
        };
        let Ok(mut ws) = accept(stream) else {
            return received_inputs;
        };
        let mut call_index = 0usize;
        while let Ok(msg) = ws.read() {
            if msg.is_close() {
                break;
            }
            let Ok(text) = msg.to_text() else {
                continue;
            };
            let req: Value = serde_json::from_str(text).unwrap();
            let id = req["id"].clone();
            let method = req["method"].as_str().unwrap_or("");
            let reply = match method {
                "Runtime.evaluate" => {
                    let expr = req["params"]["expression"].as_str().unwrap_or("");
                    if expr.contains("HARNCTL_CLAUDE_REVISION") {
                        json!({"id": id, "result": {"result": {"value": {"revision": rev, "pid": pid}}}})
                    } else {
                        json!({"id": id, "result": {"result": {"objectId": "listener-1"}}})
                    }
                }
                "Runtime.getProperties" => {
                    let oid = req["params"]["objectId"].as_str().unwrap_or("");
                    let target = if oid == "listener-1" {
                        "terminal-1"
                    } else {
                        "renderer-1"
                    };
                    json!({"id": id, "result": {"internalProperties": [{"name": "boundThis", "value": {"objectId": target}}]}})
                }
                "Runtime.callFunctionOn" => {
                    let oid = req["params"]["objectId"].as_str().unwrap_or("");
                    if oid == "terminal-1" {
                        json!({"id": id, "result": {"result": {"objectId": "oninput-1"}}})
                    } else {
                        let input = req["params"]["arguments"][0]["value"].clone();
                        received_inputs.push(input.clone());
                        let val = handler(&input, call_index);
                        call_index += 1;
                        json!({"id": id, "result": {"result": {"value": val}}})
                    }
                }
                _ => json!({"id": id, "error": {"message": "unexpected method"}}),
            };
            if ws.send(Message::text(reply.to_string())).is_err() {
                break;
            }
        }
        received_inputs
    })
}

#[test]
fn bindings_exposes_multi_select_contract_and_gates_version() {
    let dir = temp_dir("harnctl-qmulti-caps");
    write_fake_claude(&dir, "2.1.332");
    let out = run_harnctl(&dir, &["bindings"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    let entry = &payload["result"]["interfaces"]["runtime"]["question.answer-multi"];
    assert_eq!(entry["implemented"], true);
    assert_eq!(entry["command"], "runtime question answer-multi");
    assert_eq!(entry["contract"]["effect"], "submit");
    let inputs = entry["contract"]["inputs"].as_array().unwrap();
    let choice = inputs.iter().find(|i| i["name"] == "choice").unwrap();
    assert_eq!(choice["required"], true);
    assert_eq!(choice["repeatable"], true);
    let req_id = inputs.iter().find(|i| i["name"] == "request-id").unwrap();
    assert_eq!(req_id["required"], true);

    write_fake_claude(&dir, "2.1.999");
    let mismatched = run_harnctl(&dir, &["bindings"]);
    assert!(mismatched.status.success());
    let mismatched_payload: Value = serde_json::from_slice(&mismatched.stdout).unwrap();
    assert_eq!(mismatched_payload["result"]["version_match"], false);
    assert_eq!(
        mismatched_payload["result"]["interfaces"]["runtime"]["question.answer-multi"]["available"],
        false
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn two_stage_multi_select_protocol_waits_for_submit_tab_and_confirms_clear() {
    let dir = temp_dir("harnctl-qmulti-ok");
    write_fake_claude(&dir, "2.1.332");
    let sock = dir.join("mock.sock");
    let submit_attempts = Arc::new(AtomicUsize::new(0));
    let submit_attempts_bg = Arc::clone(&submit_attempts);

    let handle = spawn_mock_inspector(&sock, "2.1.332", 4242, move |input, _| {
        match input["kind"].as_str().unwrap_or("") {
            "answer_multi_prepare" => json!({
                "prepared": true,
                "request_id": input["request_id"],
                "prompt": input["expected"],
                "choices": input["choices"],
            }),
            "answer_multi_submit" => {
                let n = submit_attempts_bg.fetch_add(1, Ordering::Relaxed);
                if n == 0 {
                    json!({"waiting": true})
                } else {
                    json!({
                        "dispatched": true,
                        "request_id": input["request_id"],
                        "prompt": input["expected"],
                        "choices": input["choices"],
                    })
                }
            }
            "inspect" => json!({"pending": false, "question": null}),
            other => json!({"error": format!("unexpected kind {other}")}),
        }
    });

    let sock_str = sock.to_str().unwrap();
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "question",
            "answer-multi",
            "--socket",
            sock_str,
            "--request-id",
            "toolu_m1",
            "--expect",
            "Which features?",
            "--choice",
            "Metrics",
            "--choice",
            "Logging",
        ],
    );
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let record: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        record["meta"],
        json!({
            "harness": "claude",
            "namespace": "runtime", "binding": "question.answer-multi",
            "implementation": "inspector",
            "outcome": "dispatched"
        })
    );
    assert_eq!(
        record["result"],
        json!({
            "accepted": true,
            "request_id": "toolu_m1",
            "prompt": "Which features?",
            "choices": ["Metrics", "Logging"]
        })
    );

    let calls = handle.join().unwrap();
    let kinds: Vec<&str> = calls
        .iter()
        .map(|c| c["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "answer_multi_prepare",
            "answer_multi_submit",
            "answer_multi_submit",
            "inspect",
        ]
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_duplicate_and_reserved_choices_before_dispatching_any_mutation() {
    let dir = temp_dir("harnctl-qmulti-val");
    write_fake_claude(&dir, "2.1.332");
    let sock = dir.join("mock.sock");
    let sock_str = sock.to_str().unwrap();

    for bad_choices in [
        vec!["Metrics", "Metrics"],
        vec!["__other__"],
        vec!["__chat__"],
        vec![""],
    ] {
        let _ = fs::remove_file(&sock);
        let handle = spawn_mock_inspector(&sock, "2.1.332", 4242, |_, _| {
            json!({"error": "should not have been called"})
        });
        let mut args = vec![
            "runtime",
            "question",
            "answer-multi",
            "--socket",
            sock_str,
            "--request-id",
            "toolu_m1",
            "--expect",
            "Which features?",
        ];
        for c in &bad_choices {
            args.push("--choice");
            args.push(c);
        }
        let out = run_harnctl(&dir, &args);
        assert!(!out.status.success(), "expected rejection for {bad_choices:?}");
        let calls = handle.join().unwrap();
        assert!(
            calls.is_empty(),
            "mutation must not be dispatched on invalid input {bad_choices:?}: {calls:?}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fails_closed_when_prepare_rejects_or_submit_fails_or_revision_mismatches() {
    let dir = temp_dir("harnctl-qmulti-fail");
    write_fake_claude(&dir, "2.1.332");
    let sock = dir.join("mock.sock");
    let sock_str = sock.to_str().unwrap();

    // 1. Prepare error must never proceed to submit and must not claim prepared mutation
    let handle = spawn_mock_inspector(&sock, "2.1.332", 4242, |_, _| {
        json!({"error": "ambiguous or missing turn"})
    });
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "question",
            "answer-multi",
            "--socket",
            sock_str,
            "--request-id",
            "toolu_m1",
            "--expect",
            "Which features?",
            "--choice",
            "Metrics",
        ],
    );
    assert!(!out.status.success());
    let prep_stderr = String::from_utf8_lossy(&out.stderr);
    assert!(prep_stderr.contains("ambiguous or missing turn"), "{prep_stderr}");
    assert!(
        !prep_stderr.contains("multi-select answer prepared"),
        "pre-mutation rejection must not report partial prepare: {prep_stderr}"
    );
    let calls = handle.join().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["kind"], "answer_multi_prepare");

    // 2. Submit error must fail closed, distinguish partial mutation, record unknown trace, and never retry prepare
    let _ = fs::remove_file(&sock);
    let handle = spawn_mock_inspector(&sock, "2.1.332", 4242, |input, _| {
        if input["kind"] == "answer_multi_prepare" {
            json!({
                "prepared": true,
                "request_id": input["request_id"],
                "prompt": input["expected"],
                "choices": input["choices"],
            })
        } else {
            json!({"error": "mismatched AskUserQuestion selected choices"})
        }
    });
    let out = run_harnctl(
        &dir,
        &[
            "--trace",
            "runtime",
            "question",
            "answer-multi",
            "--socket",
            sock_str,
            "--request-id",
            "toolu_m1",
            "--expect",
            "Which features?",
            "--choice",
            "Metrics",
        ],
    );
    assert!(!out.status.success());
    let submit_stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        submit_stderr.contains("multi-select answer prepared but submit failed")
            && submit_stderr.contains("mismatched AskUserQuestion selected choices")
            && submit_stderr.contains("inspect before retrying"),
        "{submit_stderr}"
    );
    let trace_line = submit_stderr
        .lines()
        .find(|line| line.starts_with('{'))
        .expect("expected trace JSON line on stderr");
    let trace: Value = serde_json::from_str(trace_line).unwrap();
    assert_eq!(
        trace,
        json!({
            "harness": "claude",
            "namespace": "runtime", "binding": "question.answer-multi",
            "implementation": "inspector",
            "outcome": "unknown"
        })
    );
    let calls = handle.join().unwrap();
    let kinds: Vec<&str> = calls.iter().map(|c| c["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, vec!["answer_multi_prepare", "answer_multi_submit"]);

    // 3. Submit waiting timeout must distinguish partial mutation and record unknown trace
    let _ = fs::remove_file(&sock);
    let handle = spawn_mock_inspector(&sock, "2.1.332", 4242, |input, _| {
        if input["kind"] == "answer_multi_prepare" {
            json!({
                "prepared": true,
                "request_id": input["request_id"],
                "prompt": input["expected"],
                "choices": input["choices"],
            })
        } else {
            json!({"waiting": true})
        }
    });
    let out = run_harnctl(
        &dir,
        &[
            "--trace",
            "runtime",
            "question",
            "answer-multi",
            "--socket",
            sock_str,
            "--request-id",
            "toolu_m1",
            "--expect",
            "Which features?",
            "--choice",
            "Metrics",
        ],
    );
    assert!(!out.status.success());
    let wait_stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        wait_stderr.contains("multi-select answer prepared but submit tab did not become ready")
            && wait_stderr.contains("inspect before retrying"),
        "{wait_stderr}"
    );
    let calls = handle.join().unwrap();
    assert!(calls.len() >= 2 && calls[0]["kind"] == "answer_multi_prepare");
    assert!(calls[1..].iter().all(|c| c["kind"] == "answer_multi_submit"));

    // 4. Socket launch revision mismatch fails closed before any UI call
    let _ = fs::remove_file(&sock);
    let handle = spawn_mock_inspector(&sock, "2.1.000", 4242, |_, _| {
        json!({"error": "should not be reached"})
    });
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "question",
            "answer-multi",
            "--socket",
            sock_str,
            "--request-id",
            "toolu_m1",
            "--expect",
            "Which features?",
            "--choice",
            "Metrics",
        ],
    );
    assert!(!out.status.success());
    let calls = handle.join().unwrap();
    assert!(calls.is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn question_js_stage_two_enforces_exact_identity_and_recorded_answer() {
    let dir = temp_dir("harnctl-qmulti-js");
    let script = include_str!("../../src/harnesses/claude/bindings/conversation/question.js");
    let harness = r#"
const assert = require("assert");
const fs = require("fs");
const src = fs.readFileSync(process.argv[1], "utf8");
const questionControl = new Function("input", `return (${src}).call(this, input);`);

function linkTree(nodes) {
    for (let i = 0; i < nodes.length - 1; i++) {
        nodes[i].child = nodes[i + 1];
        nodes[i + 1].return = nodes[i];
    }
    return { container: { current: nodes[0] } };
}

function makeTurnNode() {
    return { memoizedProps: { turn: { getSnapshot: () => ({ isQueryActive: true, isLoading: false }) }, promptMounted: false } };
}

function makeViewRenderer({ requestId, prompt = "Which features?", multiSelect = true, hostQuestionStates = undefined, viewQuestionStates = undefined, throwOnSubmit = false }) {
    const turn = makeTurnNode();
    const host = {
        memoizedProps: {
            payload: { toolName: "AskUserQuestion", requestId },
            asked: [prompt],
            answer: () => {},
            wouldTakeAnswer: () => true,
            state: { isInTextInput: false, questionStates: hostQuestionStates },
        },
    };
    const q = {
        key: prompt,
        displayHeader: "Features",
        multiSelect,
        options: [
            { value: "Metrics", displayLabel: "Metrics", displayDescription: "" },
            { value: "Logging", displayLabel: "Logging", displayDescription: "" },
        ],
    };
    const view = {
        memoizedProps: {
            question: q,
            questions: [q],
            currentQuestionIndex: 0,
            onAnswer: () => {},
            onUpdateQuestionState: () => {},
            onSubmit: () => { if (throwOnSubmit) throw new Error("boom"); },
            wouldTakeAnswer: () => true,
            answers: {},
            questionStates: viewQuestionStates,
        },
    };
    return linkTree([turn, host, view]);
}

function makeSubmitRenderer({ requestId, prompt = "Which features?", answers, selectedValue, onFinalResponse }) {
    const turn = makeTurnNode();
    const host = {
        memoizedProps: {
            payload: { toolName: "AskUserQuestion", requestId },
            asked: [prompt],
            answer: () => {},
            wouldTakeAnswer: () => true,
            state: {
                isInTextInput: false,
                questionStates: { [prompt]: { selectedValue } },
            },
        },
    };
    const submitView = {
        memoizedProps: {
            onFinalResponse,
            questions: [{ key: prompt, multiSelect: true }],
            currentQuestionIndex: 1,
            allQuestionsAnswered: true,
            answers,
        },
    };
    return linkTree([turn, host, submitView]);
}

// 1. Stale/replaced view during Stage 2 waiting must fail immediately on request_id mismatch
{
    const renderer = makeViewRenderer({ requestId: "toolu_m2" });
    const res = questionControl.call(renderer, {
        kind: "answer_multi_submit",
        request_id: "toolu_m1",
        expected: "Which features?",
        choices: ["Metrics", "Logging"],
    });
    assert.deepStrictEqual(res, { error: "pending AskUserQuestion request_id mismatch" });
}

// 2. Matching view during Stage 2 still returns waiting: true
{
    const renderer = makeViewRenderer({ requestId: "toolu_m1" });
    const res = questionControl.call(renderer, {
        kind: "answer_multi_submit",
        request_id: "toolu_m1",
        expected: "Which features?",
        choices: ["Metrics", "Logging"],
    });
    assert.deepStrictEqual(res, { waiting: true });
}

// 3. Mismatched recorded answer string on submitView must reject without calling onFinalResponse
{
    let finalCalls = 0;
    const renderer = makeSubmitRenderer({
        requestId: "toolu_m1",
        answers: { "Which features?": "Metrics" },
        selectedValue: ["Metrics", "Logging"],
        onFinalResponse: () => { finalCalls++; },
    });
    const res = questionControl.call(renderer, {
        kind: "answer_multi_submit",
        request_id: "toolu_m1",
        expected: "Which features?",
        choices: ["Metrics", "Logging"],
    });
    assert.deepStrictEqual(res, { error: "mismatched AskUserQuestion recorded answer" });
    assert.strictEqual(finalCalls, 0);
}

// 4. Exact recorded answer string and selectedValue dispatches onFinalResponse("submit") once
{
    const calls = [];
    const renderer = makeSubmitRenderer({
        requestId: "toolu_m1",
        answers: { "Which features?": "Metrics, Logging" },
        selectedValue: ["Metrics", "Logging"],
        onFinalResponse: (arg) => { calls.push(arg); },
    });
    const res = questionControl.call(renderer, {
        kind: "answer_multi_submit",
        request_id: "toolu_m1",
        expected: "Which features?",
        choices: ["Metrics", "Logging"],
    });
    assert.deepStrictEqual(res, {
        dispatched: true,
        request_id: "toolu_m1",
        prompt: "Which features?",
        choices: ["Metrics", "Logging"],
    });
    assert.deepStrictEqual(calls, ["submit"]);
}

// 5. Throwing onFinalResponse returns structured error
{
    const renderer = makeSubmitRenderer({
        requestId: "toolu_m1",
        answers: { "Which features?": "Metrics" },
        selectedValue: ["Metrics"],
        onFinalResponse: () => { throw new Error("submit failed"); },
    });
    const res = questionControl.call(renderer, {
        kind: "answer_multi_submit",
        request_id: "toolu_m1",
        expected: "Which features?",
        choices: ["Metrics"],
    });
    assert.deepStrictEqual(res, { error: "failed to dispatch AskUserQuestion submit" });
}

// 6. Stage 1 rejects pre-existing state on host.state.questionStates even when view.questionStates is absent
{
    const renderer = makeViewRenderer({
        requestId: "toolu_m1",
        hostQuestionStates: { "Which features?": { selectedValue: ["Metrics"] } },
        viewQuestionStates: undefined,
    });
    const res = questionControl.call(renderer, {
        kind: "answer_multi_prepare",
        request_id: "toolu_m1",
        expected: "Which features?",
        choices: ["Logging"],
    });
    assert.deepStrictEqual(res, { error: "pending AskUserQuestion already has partial input or selection" });
}

// 7. Stage 1 catches mid-prepare throw and reports partial prepare mutation
{
    const renderer = makeViewRenderer({ requestId: "toolu_m1", throwOnSubmit: true });
    const res = questionControl.call(renderer, {
        kind: "answer_multi_prepare",
        request_id: "toolu_m1",
        expected: "Which features?",
        choices: ["Metrics"],
    });
    assert.deepStrictEqual(res, { error: "partial AskUserQuestion prepare mutation failed, inspect before retrying" });
}

// 8. Inspect succeeds during submitView, preserves all questions[] and answers, and handles disabled/__other__/__chat__/preview while actions still refuse them
{
    const subRenderer = makeSubmitRenderer({
        requestId: "toolu_sub",
        answers: { "Which features?": "Metrics, Logging" },
        selectedValue: ["Metrics", "Logging"],
        onFinalResponse: () => {},
    });
    const inspSub = questionControl.call(subRenderer, { kind: "inspect" });
    assert.strictEqual(inspSub.pending, true);
    assert.strictEqual(inspSub.question.phase, "submit");
    assert.strictEqual(inspSub.question.prompt, null);
    assert.strictEqual(inspSub.question.all_questions_answered, true);
    assert.deepStrictEqual(inspSub.question.answers, { "Which features?": "Metrics, Logging" });
    assert.strictEqual(inspSub.question.questions.length, 1);

    const turn = makeTurnNode();
    const host = {
        memoizedProps: {
            payload: { toolName: "AskUserQuestion", requestId: "toolu_rich" },
            asked: ["Q1", "Q2"],
            answer: () => {},
            wouldTakeAnswer: () => true,
            state: { isInTextInput: false, questionStates: { Q1: { selectedValue: "A" } } },
        },
    };
    const q1 = {
        key: "Q1",
        displayHeader: "H1",
        multiSelect: false,
        options: [
            { value: "A", displayLabel: "Alpha", displayDescription: "desc", preview: "code()" },
            { value: "B", displayLabel: "Beta", displayDescription: "", disabled: true },
            { value: "__other__", displayLabel: "Other", displayDescription: "Type custom" },
            { value: "__chat__", displayLabel: "Chat", displayDescription: "Ask in chat" },
        ],
    };
    const q2 = {
        key: "Q2",
        displayHeader: "H2",
        multiSelect: true,
        options: [{ value: "X", displayLabel: "X", displayDescription: "" }],
    };
    const view = {
        memoizedProps: {
            question: q1,
            questions: [q1, q2],
            currentQuestionIndex: 0,
            onAnswer: () => {},
            wouldTakeAnswer: () => true,
            answers: { Q1: "Alpha" },
            questionStates: { Q1: { selectedValue: "A" } },
            hideSubmitTab: false,
            hideOtherRow: false,
        },
    };
    const richRenderer = linkTree([turn, host, view]);
    const inspRich = questionControl.call(richRenderer, { kind: "inspect" });
    assert.strictEqual(inspRich.pending, true);
    assert.strictEqual(inspRich.question.phase, "question");
    assert.strictEqual(inspRich.question.questions.length, 2);
    assert.deepStrictEqual(inspRich.question.answers, { Q1: "Alpha" });
    assert.strictEqual(inspRich.question.choices.length, 4);
    assert.strictEqual(inspRich.question.choices[0].preview, "code()");
    assert.strictEqual(inspRich.question.choices[1].disabled, true);
    assert.strictEqual(inspRich.question.choices[1].selectable, false);
    assert.strictEqual(inspRich.question.choices[2].kind, "other");
    assert.strictEqual(inspRich.question.choices[3].kind, "chat");

    const ansErr = questionControl.call(richRenderer, {
        kind: "answer",
        request_id: "toolu_rich",
        expected: "Q1",
        choice: "A",
    });
    assert.strictEqual(typeof ansErr.error, "string");
}
"#;
    let js_path = dir.join("question.js");
    fs::write(&js_path, script).unwrap();
    let out = Command::new("node")
        .arg("-e")
        .arg(harness)
        .arg(&js_path)
        .current_dir(&dir)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", &dir)
        .env("TMPDIR", &dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "node failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}
