use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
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
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version} (Claude Code)'; exit 0; fi\nexit 99\n"
        ),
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
) -> thread::JoinHandle<()>
where
    F: Fn(&str, &Value, &mut VecDeque<Value>) -> Value + Send + 'static,
{
    let listener = UnixListener::bind(socket_path).unwrap();
    let rev = revision.to_owned();
    thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let Ok(mut ws) = accept(stream) else {
            return;
        };
        let mut events = VecDeque::new();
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
                    let decl = req["params"]["functionDeclaration"].as_str().unwrap_or("");
                    if oid == "terminal-1" {
                        json!({"id": id, "result": {"result": {"objectId": "oninput-1"}}})
                    } else if oid == "renderer-1" {
                        let by_val = req["params"]["returnByValue"].as_bool().unwrap_or(false);
                        let arg = req["params"]["arguments"]
                            .as_array()
                            .and_then(|a| a.first())
                            .and_then(|a| a.get("value"))
                            .cloned()
                            .unwrap_or(Value::Null);
                        let val = handler(decl, &arg, &mut events);
                        if by_val {
                            json!({"id": id, "result": {"result": {"value": val}}})
                        } else {
                            json!({"id": id, "result": {"result": {"objectId": "sub-1"}}})
                        }
                    } else if decl.contains("this.error") {
                        json!({"id": id, "result": {"result": {"value": {"error": Value::Null}}}})
                    } else if decl.contains("this.take") {
                        json!({"id": id, "result": {"result": {"value": Value::Null}}})
                    } else if decl.contains("this.next") {
                        json!({"id": id, "result": {"result": {"objectId": "promise-1"}}})
                    } else {
                        json!({"id": id, "result": {"result": {"value": Value::Null}}})
                    }
                }
                "Runtime.awaitPromise" => {
                    let ev = events
                        .pop_front()
                        .unwrap_or_else(|| json!({"error": "subscription ended"}));
                    json!({"id": id, "result": {"result": {"value": ev}}})
                }
                "Runtime.releaseObject" => json!({"id": id, "result": {}}),
                _ => json!({"id": id, "error": {"message": "unexpected method"}}),
            };
            if ws.send(Message::text(reply.to_string())).is_err() {
                break;
            }
        }
    })
}

fn sample_queue_msg(uuid: &str, text: &str, wait: Value, mode: &str, priority: &str) -> Value {
    json!({
        "text": text,
        "pre_expansion_text": text,
        "uuid": uuid,
        "agent_id": "agent-1",
        "mode": mode,
        "priority": priority,
        "wait": wait,
        "submitted_at_ms": 123.5,
        "sent_at_ms": null,
        "timestamp": "2026-12-20T00:00:00.000Z",
        "input_source": null,
        "skip_slash_commands": false,
        "suppress_workflow_keyword": null,
        "drain_only": null,
        "is_meta": null,
        "origin": {"kind": "human"},
        "pasted_contents_count": 0,
        "has_composer_enter": false,
        "has_history_entry": false,
        "has_prompt_submitted": true,
        "redacted_fields": ["promptSubmitted"]
    })
}

fn sample_turn_status(
    query_active: bool,
    loading: bool,
    stop_wait_pending: bool,
    external_loading: bool,
    generation: u64,
    last_turn_end: Value,
) -> Value {
    json!({
        "query_active": query_active,
        "loading": loading,
        "external_loading": external_loading,
        "stop_wait_pending": stop_wait_pending,
        "idle_compacting": false,
        "submit_count": generation,
        "prompt_marks": generation,
        "last_query_completion_time": 0,
        "last_turn_stop_time": 0,
        "last_turn_end": last_turn_end,
        "next_step": null,
        "env_onboarding_offered": false,
        "has_abort_controller": query_active,
        "aborted": if query_active { json!(false) } else { Value::Null },
        "generation": generation,
        "guard_active": query_active,
        "guard_running": query_active,
        "guard_status": if query_active { "running" } else { "idle" },
        "omitted_fields": []
    })
}

#[test]
fn discovery_exposes_faithful_observe_and_inspect_contracts() {
    let dir = temp_dir("cl-obs-disc");
    write_fake_claude(&dir, "2.1.332");
    let out = run_harnctl(&dir, &["bindings"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let rt = &doc["result"]["interfaces"]["runtime"];

    for (name, field) in [
        ("queue", "messages"),
        ("turn.status", "stop_wait_pending"),
        ("turn.stream", "tool_progress"),
    ] {
        let entry = &rt[name];
        assert_eq!(entry["implemented"], true, "{name}");
        assert_eq!(entry["contract"]["output"]["mode"], "json", "{name}");
        assert!(
            entry["contract"]["output"]["schema"]["properties"][field].is_object(),
            "{name} missing {field}"
        );
    }
    for (name, field) in [
        ("queue.observe", "messages"),
        ("turn.observe", "generation"),
    ] {
        let entry = &rt[name];
        assert_eq!(entry["implemented"], true, "{name}");
        assert_eq!(entry["contract"]["output"]["mode"], "ndjson", "{name}");
        assert!(
            entry["contract"]["output"]["schema"]["properties"][field].is_object(),
            "{name} missing {field}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inspect_queue_turn_status_and_turn_stream_preserve_fields_and_redaction() {
    let dir = temp_dir("cl-obs-insp");
    write_fake_claude(&dir, "2.1.332");

    // 1. queue: multiplicity + wait=false vs null + redacted_fields
    let sock = dir.join("q.sock");
    let server = spawn_mock_inspector(&sock, "2.1.332", 4242, |_, _, _| {
        json!({
            "messages": [
                sample_queue_msg("u-1", "dup", json!(false), "prompt", "next"),
                sample_queue_msg("u-2", "dup", Value::Null, "bash", "now"),
            ]
        })
    });
    let out = run_harnctl(
        &dir,
        &["runtime", "inspect", "queue", "--socket", sock.to_str().unwrap()],
    );
    server.join().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let res: Value = serde_json::from_slice(&out.stdout).unwrap();
    let msgs = res["result"]["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["uuid"], "u-1");
    assert_eq!(msgs[0]["wait"], false);
    assert_eq!(msgs[1]["uuid"], "u-2");
    assert_eq!(msgs[1]["wait"], Value::Null);
    assert_eq!(msgs[1]["mode"], "bash");
    assert_eq!(msgs[1]["priority"], "now");

    // 2. turn.status: full snapshot fields preserved
    let sock_t = dir.join("t.sock");
    let server = spawn_mock_inspector(&sock_t, "2.1.332", 4242, |_, _, _| {
        sample_turn_status(true, false, true, true, 3, json!("completed"))
    });
    let out = run_harnctl(
        &dir,
        &["runtime", "inspect", "turn.status", "--socket", sock_t.to_str().unwrap()],
    );
    server.join().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let res: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(res["result"]["stop_wait_pending"], true);
    assert_eq!(res["result"]["external_loading"], true);
    assert_eq!(res["result"]["generation"], 3);
    assert_eq!(res["result"]["last_turn_end"], "completed");

    // 3. turn.stream: preserves tool input, Map/Set fields, and excludes hidden thinking
    let sock_s = dir.join("s.sock");
    let server = spawn_mock_inspector(&sock_s, "2.1.332", 4242, |_, _, _| {
        json!({
            "tool_uses": [{
                "index": 0,
                "id": "toolu_1",
                "name": "Bash",
                "type": "tool_use",
                "input": {"command": "echo ok"},
                "extra": null
            }],
            "thinking": {
                "streaming": true,
                "streaming_ended_at": null,
                "thinking_present": true,
                "redacted_fields": ["thinking"]
            },
            "user_input_on_processing": "hello",
            "placeholder_origin": {"kind": "human"},
            "following_prompts_on_processing": [],
            "placeholder_waited_in_queue": false,
            "tool_progress": [{"tool_use_id": "toolu_1", "progress": {"elapsed": 1.2}}],
            "prompts_awaiting_model": ["p-1"],
            "settled_reply": [],
            "omitted_fields": []
        })
    });
    let out = run_harnctl(
        &dir,
        &["runtime", "inspect", "turn.stream", "--socket", sock_s.to_str().unwrap()],
    );
    server.join().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let res: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(res["result"]["tool_uses"][0]["input"]["command"], "echo ok");
    assert_eq!(res["result"]["thinking"]["redacted_fields"], json!(["thinking"]));
    assert_eq!(res["result"]["tool_progress"][0]["tool_use_id"], "toolu_1");
    assert_eq!(res["result"]["prompts_awaiting_model"], json!(["p-1"]));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn observe_streams_distinct_transitions_and_fails_closed_on_malformed_shapes() {
    let dir = temp_dir("cl-obs-strm");
    write_fake_claude(&dir, "2.1.332");

    // Pre-connect invalid limit checks
    let sock_bad = dir.join("bad.sock");
    for limit in ["0", "-1", "abc"] {
        for sub in ["queue", "turn"] {
            assert!(
                !run_harnctl(
                    &dir,
                    &["runtime", "observe", sub, "--socket", sock_bad.to_str().unwrap(), "--limit", limit]
                )
                .status
                .success()
            );
        }
    }

    // 1. queue.observe preserves distinct uuid/wait=false/null transitions
    let sock_q = dir.join("qo.sock");
    let server = spawn_mock_inspector(&sock_q, "2.1.332", 4242, |_, _, events| {
        events.push_back(json!({
            "event": "snapshot",
            "messages": [sample_queue_msg("u-1", "same", json!(true), "prompt", "next")]
        }));
        events.push_back(json!({
            "event": "change",
            "messages": [sample_queue_msg("u-2", "same", json!(false), "prompt", "now")]
        }));
        Value::Null
    });
    let out = run_harnctl(
        &dir,
        &["runtime", "observe", "queue", "--socket", sock_q.to_str().unwrap(), "--limit", "2"],
    );
    server.join().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["result"]["messages"][0]["uuid"], "u-1");
    assert_eq!(lines[1]["result"]["event"], "change");
    assert_eq!(lines[1]["result"]["messages"][0]["uuid"], "u-2");
    assert_eq!(lines[1]["result"]["messages"][0]["wait"], false);

    // 2. turn.observe preserves stop_wait_pending & generation transitions
    let sock_t = dir.join("to.sock");
    let server = spawn_mock_inspector(&sock_t, "2.1.332", 4242, |_, _, events| {
        let mut s0 = sample_turn_status(true, true, false, false, 1, Value::Null);
        s0["event"] = json!("snapshot");
        let mut s1 = sample_turn_status(true, true, true, false, 1, Value::Null);
        s1["event"] = json!("change");
        events.push_back(s0);
        events.push_back(s1);
        Value::Null
    });
    let out = run_harnctl(
        &dir,
        &["runtime", "observe", "turn", "--socket", sock_t.to_str().unwrap(), "--limit", "2"],
    );
    server.join().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["result"]["stop_wait_pending"], false);
    assert_eq!(lines[1]["result"]["stop_wait_pending"], true);

    // 3. Fail-closed on malformed shape from inspector
    let sock_mal = dir.join("mal.sock");
    let server = spawn_mock_inspector(&sock_mal, "2.1.332", 4242, |_, _, _| {
        json!({"query_active": false, "loading": false})
    });
    let bad = run_harnctl(
        &dir,
        &["runtime", "inspect", "turn.status", "--socket", sock_mal.to_str().unwrap()],
    );
    server.join().unwrap();
    assert!(!bad.status.success());
    assert!(bad.stdout.is_empty());

    let _ = fs::remove_dir_all(&dir);
}
