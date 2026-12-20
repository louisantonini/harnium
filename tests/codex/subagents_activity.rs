use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tungstenite::{Message, WebSocket};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let dir = PathBuf::from("/tmp").join(format!(
            "hc-sact-{prefix}-{}-{n}-{:x}",
            std::process::id(),
            nanos % 0xffff_ffff
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod 0700 temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_fake_codex(dir: &Path, version: &str) {
    let bin = dir.join("codex");
    fs::write(&bin, format!("#!/bin/sh\necho 'codex-cli {version}'\n")).expect("write fake codex");
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).expect("chmod fake codex");
}

fn run_harnctl(bin_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_harnctl"))
        .env_clear()
        .env("PATH", bin_dir)
        .env("HOME", bin_dir)
        .env("CODEX_HOME", bin_dir)
        .args(args)
        .output()
        .expect("run harnctl")
}

fn spawn_mock_ws_server<F>(socket_path: &Path, handler: F) -> thread::JoinHandle<()>
where
    F: FnOnce(WebSocket<UnixStream>) + Send + 'static,
{
    let listener = UnixListener::bind(socket_path).expect("bind mock unix socket");
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600)).expect("chmod 0600 socket");
    thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            if let Ok(ws) = tungstenite::accept(stream) {
                handler(ws);
            }
        }
    })
}

fn read_json(ws: &mut WebSocket<UnixStream>) -> Value {
    loop {
        match ws.read().expect("read ws frame") {
            Message::Text(text) => return serde_json::from_str(&text).expect("parse json"),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected ws frame: {other:?}"),
        }
    }
}

fn write_json(ws: &mut WebSocket<UnixStream>, value: &Value) {
    ws.send(Message::text(value.to_string()))
        .expect("send ws text");
}

fn handle_initialize(ws: &mut WebSocket<UnixStream>) {
    let init = read_json(ws);
    assert_eq!(init["method"], "initialize");
    assert_eq!(init["params"]["capabilities"]["experimentalApi"], false);
    write_json(
        ws,
        &json!({
            "id": init["id"],
            "result": {
                "userAgent": "codex_app_server_daemon/0.179.0 (macOS; arm64)",
                "codexHome": "/tmp/mock-codex-home",
                "platformFamily": "unix",
                "platformOs": "macos"
            }
        }),
    );
    let initialized = read_json(ws);
    assert_eq!(initialized["method"], "initialized");
    assert!(initialized.get("id").is_none());
}

fn handle_loaded_read_and_resume(ws: &mut WebSocket<UnixStream>, thread_id: &str) {
    let read_req = read_json(ws);
    assert_eq!(read_req["method"], "thread/read");
    assert_eq!(read_req["params"]["threadId"], thread_id);
    assert_eq!(read_req["params"]["includeTurns"], false);
    write_json(
        ws,
        &json!({
            "id": read_req["id"],
            "result": {
                "thread": {
                    "id": thread_id,
                    "ephemeral": false,
                    "status": { "type": "active", "activeFlags": [] }
                }
            }
        }),
    );

    let resume_req = read_json(ws);
    assert_eq!(resume_req["method"], "thread/resume");
    let params = resume_req["params"]
        .as_object()
        .expect("resume params object");
    assert_eq!(
        params.get("threadId").and_then(Value::as_str),
        Some(thread_id)
    );
    assert_eq!(
        params.get("excludeTurns").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(params.len(), 2, "thread/resume must not pass config overrides");
    write_json(
        ws,
        &json!({
            "id": resume_req["id"],
            "result": {
                "thread": {
                    "id": thread_id,
                    "ephemeral": false,
                    "status": { "type": "active", "activeFlags": [] }
                }
            }
        }),
    );
}

fn handle_unsubscribe(ws: &mut WebSocket<UnixStream>, thread_id: &str) {
    let unsub = read_json(ws);
    assert_eq!(unsub["method"], "thread/unsubscribe");
    assert_eq!(unsub["params"]["threadId"], thread_id);
    write_json(
        ws,
        &json!({
            "id": unsub["id"],
            "result": { "status": "unsubscribed" }
        }),
    );
}

#[test]
fn subagents_activity_observes_lifecycle_and_drops_non_activity_items() {
    let dir = TempDir::new("lifecycle");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");

    let handle = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-parent");

        // Non-thread notification -> dropped_non_thread_count
        write_json(&mut ws, &json!({ "method": "account/updated", "params": {} }));

        // Other-thread subAgentActivity -> dropped_other_thread_count
        write_json(
            &mut ws,
            &json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-other",
                    "turnId": "turn-1",
                    "completedAtMs": 999,
                    "item": {
                        "type": "subAgentActivity",
                        "id": "act-other",
                        "kind": "started",
                        "agentThreadId": "thr-other-child",
                        "agentPath": "/root/other"
                    }
                }
            }),
        );

        // Non-activity items on target thread (including collabAgentToolCall) -> dropped_non_activity_count
        write_json(
            &mut ws,
            &json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-1",
                    "completedAtMs": 1000,
                    "item": {
                        "type": "collabAgentToolCall",
                        "id": "call-1",
                        "tool": "spawnAgent",
                        "status": "completed",
                        "senderThreadId": "thr-parent",
                        "receiverThreadIds": ["thr-child-1"],
                        "agentsStates": {}
                    }
                }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-1",
                    "itemId": "msg-1",
                    "delta": "working"
                }
            }),
        );

        // Full subAgentActivity lifecycle on target thread
        write_json(
            &mut ws,
            &json!({
                "method": "item/started",
                "emittedAtMs": 1797805843500i64,
                "extraActivityEnvelope": "kept",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-1",
                    "startedAtMs": 1001,
                    "item": {
                        "type": "subAgentActivity",
                        "id": "act-1",
                        "kind": "started",
                        "agentThreadId": "thr-child-1",
                        "agentPath": "/root/worker",
                        "model": "gpt-5.4",
                        "reasoningEffort": "medium"
                    }
                }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-1",
                    "completedAtMs": 1005,
                    "item": {
                        "type": "subAgentActivity",
                        "id": "act-1",
                        "kind": "started",
                        "agentThreadId": "thr-child-1",
                        "agentPath": "/root/worker",
                        "model": "gpt-5.4",
                        "reasoningEffort": "medium",
                        "startedAtMs": 1001,
                        "completedAtMs": 1005
                    }
                }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-1",
                    "completedAtMs": 1010,
                    "item": {
                        "type": "subAgentActivity",
                        "id": "act-2",
                        "kind": "interacted",
                        "agentThreadId": "thr-child-1",
                        "agentPath": "/root/worker"
                    }
                }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-1",
                    "completedAtMs": 1015,
                    "item": {
                        "type": "subAgentActivity",
                        "id": "act-3",
                        "kind": "interrupted",
                        "agentThreadId": "thr-child-1",
                        "agentPath": "/root/worker"
                    }
                }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-1",
                    "completedAtMs": 1020,
                    "item": {
                        "type": "subAgentActivity",
                        "id": "act-4",
                        "kind": "completed",
                        "agentThreadId": "thr-child-1",
                        "agentPath": "/root/worker"
                    }
                }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-parent",
                    "turn": { "id": "turn-1", "status": "completed", "items": [], "error": null }
                }
            }),
        );

        handle_unsubscribe(&mut ws, "thr-parent");
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "subagents",
            "activity",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr-parent",
            "--timeout-ms",
            "3000",
            "--until-turn-end",
        ],
    );
    handle.join().expect("mock server thread");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse cli json");
    assert_eq!(payload["meta"]["harness"], "codex");
    assert_eq!(
        payload["meta"]["binding"],
        "subagents.protocol.observe-activity"
    );
    assert_eq!(payload["meta"]["implementation"], "daemon");
    assert_eq!(payload["meta"]["outcome"], "observed");

    let res = &payload["result"];
    assert_eq!(res["thread_id"], "thr-parent");
    assert_eq!(res["observed_count"], 5);
    assert_eq!(res["dropped_non_thread_count"], 1);
    assert_eq!(res["dropped_other_thread_count"], 1);
    assert_eq!(res["dropped_other_turn_count"], 0);
    // collabAgentToolCall + agentMessage/delta + turn/completed
    assert_eq!(res["dropped_non_activity_count"], 3);
    assert_eq!(res["dropped_filtered_activity_count"], 0);
    assert_eq!(res["stop_reason"], "turn_completed");
    assert_eq!(res["truncated"], false);
    assert_eq!(res["subscription"]["unsubscribed"], true);

    let activities = res["activities"].as_array().expect("activities array");
    assert_eq!(activities.len(), 5);
    assert_eq!(activities[0]["seq"], 1);
    assert_eq!(activities[0]["phase"], "started");
    assert_eq!(activities[0]["kind"], "started");
    assert_eq!(activities[0]["agent_thread_id"], "thr-child-1");
    assert_eq!(activities[0]["agent_path"], "/root/worker");
    assert_eq!(activities[0]["model"], "gpt-5.4");
    assert_eq!(activities[0]["reasoning_effort"], "medium");
    assert_eq!(activities[0]["started_at_ms"], 1001);
    assert_eq!(activities[0]["emitted_at_ms"], 1_797_805_843_500i64);
    assert_eq!(activities[0]["notification"]["emittedAtMs"], 1_797_805_843_500i64);
    assert_eq!(activities[0]["notification"]["extraActivityEnvelope"], "kept");
    assert_eq!(activities[1]["phase"], "completed");
    assert_eq!(activities[1]["completed_at_ms"], 1005);
    assert_eq!(activities[2]["kind"], "interacted");
    assert_eq!(activities[3]["kind"], "interrupted");
    assert_eq!(activities[4]["kind"], "completed");
}

#[test]
fn subagents_activity_filters_by_agent_kind_turn_and_limit() {
    let dir = TempDir::new("filters");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");

    let handle = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-parent");

        // Wrong turn -> dropped_other_turn_count
        write_json(
            &mut ws,
            &json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-other",
                    "completedAtMs": 100,
                    "item": {
                        "type": "subAgentActivity",
                        "id": "a0",
                        "kind": "completed",
                        "agentThreadId": "thr-child-2",
                        "agentPath": "/root/two"
                    }
                }
            }),
        );
        // Wrong agent -> dropped_filtered_activity_count
        write_json(
            &mut ws,
            &json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-1",
                    "completedAtMs": 101,
                    "item": {
                        "type": "subAgentActivity",
                        "id": "a1",
                        "kind": "completed",
                        "agentThreadId": "thr-child-1",
                        "agentPath": "/root/one"
                    }
                }
            }),
        );
        // Wrong kind -> dropped_filtered_activity_count
        write_json(
            &mut ws,
            &json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-1",
                    "completedAtMs": 102,
                    "item": {
                        "type": "subAgentActivity",
                        "id": "a2",
                        "kind": "started",
                        "agentThreadId": "thr-child-2",
                        "agentPath": "/root/two"
                    }
                }
            }),
        );
        // Matching activity -> accepted (hits --limit 1)
        write_json(
            &mut ws,
            &json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-1",
                    "completedAtMs": 103,
                    "item": {
                        "type": "subAgentActivity",
                        "id": "a3",
                        "kind": "completed",
                        "agentThreadId": "thr-child-2",
                        "agentPath": "/root/two"
                    }
                }
            }),
        );

        handle_unsubscribe(&mut ws, "thr-parent");
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "subagents",
            "activity",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr-parent",
            "--turn",
            "turn-1",
            "--agent",
            "thr-child-2",
            "--kind",
            "completed",
            "--limit",
            "1",
            "--timeout-ms",
            "3000",
        ],
    );
    handle.join().expect("mock server thread");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse cli json");
    let res = &payload["result"];
    assert_eq!(res["turn_filter"], "turn-1");
    assert_eq!(res["agent_filter"], "thr-child-2");
    assert_eq!(res["kind_filter"], "completed");
    assert_eq!(res["observed_count"], 1);
    assert_eq!(res["dropped_other_turn_count"], 1);
    assert_eq!(res["dropped_filtered_activity_count"], 2);
    assert_eq!(res["dropped_non_activity_count"], 0);
    assert_eq!(res["stop_reason"], "limit_reached");
    assert_eq!(res["truncated"], true);
    assert_eq!(res["activities"][0]["item_id"], "a3");
}

#[test]
fn subagents_activity_refuses_unloaded_thread_without_calling_resume() {
    let dir = TempDir::new("unloaded");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let resume_called = Arc::new(AtomicBool::new(false));
    let resume_called_srv = Arc::clone(&resume_called);

    let handle = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        let read_req = read_json(&mut ws);
        assert_eq!(read_req["method"], "thread/read");
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "id": "thr-cold",
                        "ephemeral": false,
                        "status": { "type": "notLoaded" }
                    }
                }
            }),
        );
        if let Ok(Message::Text(text)) = ws.read()
            && text.contains("thread/resume")
        {
            resume_called_srv.store(true, Ordering::SeqCst);
        }
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "subagents",
            "activity",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr-cold",
            "--timeout-ms",
            "500",
        ],
    );
    handle.join().expect("mock server thread");
    assert!(!out.status.success());
    assert!(!resume_called.load(Ordering::SeqCst));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not loaded"), "stderr: {stderr}");
}

#[test]
fn subagents_activity_aborts_passively_on_server_request() {
    let dir = TempDir::new("passive");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let client_replied = Arc::new(AtomicBool::new(false));
    let client_replied_srv = Arc::clone(&client_replied);

    let handle = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-parent");
        write_json(
            &mut ws,
            &json!({
                "id": 99,
                "method": "item/commandExecution/requestApproval",
                "params": {
                    "threadId": "thr-parent",
                    "turnId": "turn-1",
                    "itemId": "cmd-1"
                }
            }),
        );
        if let Ok(Message::Text(_)) = ws.read() {
            client_replied_srv.store(true, Ordering::SeqCst);
        }
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "subagents",
            "activity",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr-parent",
            "--timeout-ms",
            "2000",
        ],
    );
    handle.join().expect("mock server thread");
    assert!(!out.status.success());
    assert!(
        !client_replied.load(Ordering::SeqCst),
        "observer must not send any frame after a server request"
    );
}

#[test]
fn subagents_activity_rejects_invalid_args_before_connecting() {
    let dir = TempDir::new("badargs");
    write_fake_codex(dir.path(), "0.179.0");
    let missing_sock = dir.path().join("does-not-exist.sock");

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "subagents",
            "activity",
            "--socket",
            missing_sock.to_str().unwrap(),
            "--thread",
            "thr-parent",
            "--kind",
            "invalid",
        ],
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("invalid --kind"), "stderr: {stderr}");
}
