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
fn capabilities_exposes_multi_select_contract_and_gates_version() {
    let dir = temp_dir("harnctl-qmulti-caps");
    write_fake_claude(&dir, "2.1.332");
    let out = run_harnctl(&dir, &["capabilities"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    let entry = &payload["result"]["reference"]["question.answer-multi"];
    assert_eq!(entry["implemented"], true);
    assert_eq!(entry["command"], "question answer-multi");
    assert_eq!(entry["contract"]["effect"], "submit");
    let inputs = entry["contract"]["inputs"].as_array().unwrap();
    let choice = inputs.iter().find(|i| i["name"] == "choice").unwrap();
    assert_eq!(choice["required"], true);
    assert_eq!(choice["repeatable"], true);
    let req_id = inputs.iter().find(|i| i["name"] == "request-id").unwrap();
    assert_eq!(req_id["required"], true);

    write_fake_claude(&dir, "2.1.999");
    let mismatched = run_harnctl(&dir, &["capabilities"]);
    assert!(mismatched.status.success());
    let mismatched_payload: Value = serde_json::from_slice(&mismatched.stdout).unwrap();
    assert_eq!(mismatched_payload["result"]["version_match"], false);
    assert_eq!(
        mismatched_payload["result"]["reference"]["question.answer-multi"]["verified"],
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
            "capability": "question.answer-multi",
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

    // 1. Prepare error must never proceed to submit
    let handle = spawn_mock_inspector(&sock, "2.1.332", 4242, |_, _| {
        json!({"error": "ambiguous or missing turn"})
    });
    let out = run_harnctl(
        &dir,
        &[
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
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["kind"], "answer_multi_prepare");

    // 2. Submit error must fail closed and never retry prepare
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
    let kinds: Vec<&str> = calls.iter().map(|c| c["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, vec!["answer_multi_prepare", "answer_multi_submit"]);

    // 3. Socket launch revision mismatch fails closed before any UI call
    let _ = fs::remove_file(&sock);
    let handle = spawn_mock_inspector(&sock, "2.1.000", 4242, |_, _| {
        json!({"error": "should not be reached"})
    });
    let out = run_harnctl(
        &dir,
        &[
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
