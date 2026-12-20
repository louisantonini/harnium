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
            "hc-ev-{prefix}-{}-{n}-{:x}",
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
    let params = resume_req["params"].as_object().expect("resume params object");
    assert_eq!(params.get("threadId").and_then(Value::as_str), Some(thread_id));
    assert_eq!(params.get("excludeTurns").and_then(Value::as_bool), Some(true));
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
fn turn_events_observes_loaded_thread_filters_other_threads_and_unsubscribes() {
    let dir = TempDir::new("lifecycle");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-live");

        // Non-thread global notification (should be dropped).
        write_json(
            &mut ws,
            &json!({ "method": "skills/changed", "params": {} }),
        );
        // Other thread notification (should be dropped).
        write_json(
            &mut ws,
            &json!({
                "method": "turn/started",
                "params": {
                    "threadId": "thr-other",
                    "turn": { "id": "turn-other", "status": "inProgress", "items": [], "error": null }
                }
            }),
        );
        // Target thread lifecycle.
        write_json(
            &mut ws,
            &json!({
                "method": "turn/started",
                "params": {
                    "threadId": "thr-live",
                    "turn": { "id": "turn-1", "status": "inProgress", "items": [], "error": null }
                }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "item/started",
                "params": {
                    "threadId": "thr-live",
                    "turnId": "turn-1",
                    "startedAtMs": 100,
                    "item": { "id": "item-1", "type": "agentMessage", "text": "" }
                }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": "thr-live",
                    "turnId": "turn-1",
                    "itemId": "item-1",
                    "delta": "mock-reply"
                }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-live",
                    "turnId": "turn-1",
                    "completedAtMs": 200,
                    "item": { "id": "item-1", "type": "agentMessage", "text": "mock-reply" }
                }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-live",
                    "turn": { "id": "turn-1", "status": "completed", "items": [], "error": null }
                }
            }),
        );

        handle_unsubscribe(&mut ws, "thr-live");
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "events",
            "--socket",
            &sock_str,
            "--thread",
            "thr-live",
            "--until-turn-end",
            "--timeout-ms",
            "2000",
        ],
    );
    server.join().expect("server thread");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse json output");
    assert_eq!(payload["meta"]["harness"], "codex");
    assert_eq!(payload["meta"]["binding"], "protocol.turn.events");
    assert_eq!(payload["meta"]["implementation"], "daemon");
    assert_eq!(payload["meta"]["outcome"], "observed");

    let res = &payload["result"];
    assert_eq!(res["thread_id"], "thr-live");
    assert_eq!(res["stop_reason"], "turn_completed");
    assert_eq!(res["truncated"], false);
    assert_eq!(res["observed_count"], 5);
    assert_eq!(res["dropped_other_thread_count"], 1);
    assert_eq!(res["dropped_non_thread_count"], 1);
    assert_eq!(res["dropped_other_turn_count"], 0);
    assert_eq!(res["subscription"]["method"], "thread/resume");
    assert_eq!(res["subscription"]["exclude_turns"], true);
    assert_eq!(res["subscription"]["unsubscribed"], true);

    let events = res["events"].as_array().expect("events array");
    let methods: Vec<&str> = events
        .iter()
        .map(|e| e["method"].as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        vec![
            "turn/started",
            "item/started",
            "item/agentMessage/delta",
            "item/completed",
            "turn/completed",
        ]
    );
    assert_eq!(events[2]["delta"], "mock-reply");
    assert_eq!(events[4]["status"], "completed");
}

#[test]
fn turn_events_refuses_not_loaded_thread_without_calling_resume() {
    let dir = TempDir::new("notloaded");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();
    let resume_called = Arc::new(AtomicBool::new(false));
    let resume_called_srv = Arc::clone(&resume_called);

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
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
        // Ensure the client closes without calling thread/resume.
        while let Ok(frame) = ws.read() {
            if let Message::Text(text) = frame {
                if text.contains("thread/resume") {
                    resume_called_srv.store(true, Ordering::SeqCst);
                }
            } else if matches!(frame, Message::Close(_)) {
                break;
            }
        }
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "events",
            "--socket",
            &sock_str,
            "--thread",
            "thr-cold",
        ],
    );
    server.join().expect("server thread");
    assert!(!out.status.success());
    assert!(!resume_called.load(Ordering::SeqCst));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not loaded"), "stderr was: {stderr}");
}

#[test]
fn turn_events_enforces_turn_filter_and_limit_bound() {
    let dir = TempDir::new("limit");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-limit");

        write_json(
            &mut ws,
            &json!({
                "method": "item/agentMessage/delta",
                "params": { "threadId": "thr-limit", "turnId": "turn-1", "itemId": "i1", "delta": "skip" }
            }),
        );
        for (idx, chunk) in ["a", "b", "c"].iter().enumerate() {
            write_json(
                &mut ws,
                &json!({
                    "method": "item/agentMessage/delta",
                    "params": { "threadId": "thr-limit", "turnId": "turn-2", "itemId": format!("i{idx}"), "delta": chunk }
                }),
            );
        }
        handle_unsubscribe(&mut ws, "thr-limit");
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "events",
            "--socket",
            &sock_str,
            "--thread",
            "thr-limit",
            "--turn",
            "turn-2",
            "--limit",
            "2",
            "--timeout-ms",
            "2000",
        ],
    );
    server.join().expect("server thread");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse json");
    let res = &payload["result"];
    assert_eq!(res["stop_reason"], "limit_reached");
    assert_eq!(res["truncated"], true);
    assert_eq!(res["observed_count"], 2);
    assert_eq!(res["dropped_other_turn_count"], 1);
    assert_eq!(res["subscription"]["unsubscribed"], true);
    assert_eq!(res["events"][0]["delta"], "a");
    assert_eq!(res["events"][1]["delta"], "b");
}

#[test]
fn turn_events_enforces_timeout_ms_bound_and_unsubscribes() {
    let dir = TempDir::new("timeout");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-timeout");
        write_json(
            &mut ws,
            &json!({
                "method": "turn/started",
                "params": {
                    "threadId": "thr-timeout",
                    "turn": { "id": "turn-1", "status": "inProgress", "items": [], "error": null }
                }
            }),
        );
        handle_unsubscribe(&mut ws, "thr-timeout");
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "events",
            "--socket",
            &sock_str,
            "--thread",
            "thr-timeout",
            "--until-turn-end",
            "--timeout-ms",
            "80",
        ],
    );
    server.join().expect("server thread");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse json");
    let res = &payload["result"];
    assert_eq!(res["stop_reason"], "timeout");
    assert_eq!(res["truncated"], true);
    assert_eq!(res["observed_count"], 1);
    assert_eq!(res["subscription"]["unsubscribed"], true);
}

fn collect_remaining_text_frames(ws: &mut WebSocket<UnixStream>) -> Vec<String> {
    let mut frames = Vec::new();
    while let Ok(frame) = ws.read() {
        match frame {
            Message::Text(text) => frames.push(text.to_string()),
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => {}
        }
    }
    frames
}

#[test]
fn turn_events_aborts_passively_without_replying_to_server_request_during_observation() {
    let dir = TempDir::new("srvreq-obs");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();
    let unexpected_frames = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let unexpected_frames_srv = Arc::clone(&unexpected_frames);

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-req");
        write_json(
            &mut ws,
            &json!({
                "id": 99,
                "method": "item/commandExecution/requestApproval",
                "params": { "threadId": "thr-req", "turnId": "turn-1", "itemId": "i1" }
            }),
        );
        *unexpected_frames_srv.lock().unwrap() = collect_remaining_text_frames(&mut ws);
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "events",
            "--socket",
            &sock_str,
            "--thread",
            "thr-req",
            "--timeout-ms",
            "1000",
        ],
    );
    server.join().expect("server thread");
    assert!(!out.status.success());
    let frames = unexpected_frames.lock().unwrap();
    assert!(
        frames.is_empty(),
        "passive observer must never send any JSON-RPC frame after a server request, got: {frames:?}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("aborted passively without replying to daemon server request"),
        "stderr was: {stderr}"
    );
    assert!(
        !stderr.contains("rejected"),
        "passive observer must not report rejection: {stderr}"
    );
}

#[test]
fn turn_events_never_replies_to_server_request_during_preflight_read() {
    let dir = TempDir::new("srvreq-read");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();
    let unexpected_frames = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let unexpected_frames_srv = Arc::clone(&unexpected_frames);

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        let read_req = read_json(&mut ws);
        assert_eq!(read_req["method"], "thread/read");
        write_json(
            &mut ws,
            &json!({
                "id": 101,
                "method": "item/tool/requestUserInput",
                "params": { "threadId": "thr-preflight", "turnId": "turn-1", "itemId": "i1" }
            }),
        );
        *unexpected_frames_srv.lock().unwrap() = collect_remaining_text_frames(&mut ws);
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "events",
            "--socket",
            &sock_str,
            "--thread",
            "thr-preflight",
            "--timeout-ms",
            "1000",
        ],
    );
    server.join().expect("server thread");
    assert!(!out.status.success());
    let frames = unexpected_frames.lock().unwrap();
    assert!(
        frames.is_empty(),
        "passive observer must never reply to server request during preflight thread/read, got: {frames:?}"
    );
}

#[test]
fn turn_events_never_replies_to_server_request_during_resume() {
    let dir = TempDir::new("srvreq-resume");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();
    let unexpected_frames = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let unexpected_frames_srv = Arc::clone(&unexpected_frames);

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        let read_req = read_json(&mut ws);
        assert_eq!(read_req["method"], "thread/read");
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "id": "thr-resume-req",
                        "ephemeral": false,
                        "status": { "type": "active", "activeFlags": ["waitingOnApproval"] }
                    }
                }
            }),
        );
        let resume_req = read_json(&mut ws);
        assert_eq!(resume_req["method"], "thread/resume");
        write_json(
            &mut ws,
            &json!({
                "id": 102,
                "method": "item/fileChange/requestApproval",
                "params": { "threadId": "thr-resume-req", "turnId": "turn-1", "itemId": "i1" }
            }),
        );
        *unexpected_frames_srv.lock().unwrap() = collect_remaining_text_frames(&mut ws);
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "events",
            "--socket",
            &sock_str,
            "--thread",
            "thr-resume-req",
            "--timeout-ms",
            "1000",
        ],
    );
    server.join().expect("server thread");
    assert!(!out.status.success());
    let frames = unexpected_frames.lock().unwrap();
    assert!(
        frames.is_empty(),
        "passive observer must never reply to server request during thread/resume, got: {frames:?}"
    );
}

#[test]
fn turn_events_never_replies_to_server_request_during_unsubscribe() {
    let dir = TempDir::new("srvreq-unsub");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();
    let unexpected_frames = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let unexpected_frames_srv = Arc::clone(&unexpected_frames);

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-unsub-req");
        write_json(
            &mut ws,
            &json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-unsub-req",
                    "turn": { "id": "turn-1", "status": "completed", "items": [], "error": null }
                }
            }),
        );
        let unsub_req = read_json(&mut ws);
        assert_eq!(unsub_req["method"], "thread/unsubscribe");
        write_json(
            &mut ws,
            &json!({
                "id": 103,
                "method": "item/commandExecution/requestApproval",
                "params": { "threadId": "thr-unsub-req", "turnId": "turn-2", "itemId": "i2" }
            }),
        );
        *unexpected_frames_srv.lock().unwrap() = collect_remaining_text_frames(&mut ws);
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "events",
            "--socket",
            &sock_str,
            "--thread",
            "thr-unsub-req",
            "--until-turn-end",
            "--timeout-ms",
            "1000",
        ],
    );
    server.join().expect("server thread");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let frames = unexpected_frames.lock().unwrap();
    assert!(
        frames.is_empty(),
        "passive observer must never reply to server request during thread/unsubscribe, got: {frames:?}"
    );
    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse json");
    assert_eq!(payload["result"]["stop_reason"], "turn_completed");
    assert_eq!(payload["result"]["subscription"]["unsubscribed"], false);
}

#[test]
fn turn_events_rejects_invalid_args_before_touching_socket() {
    let dir = TempDir::new("invalid");
    write_fake_codex(dir.path(), "0.179.0");
    let missing_sock = dir.path().join("does-not-exist.sock");
    let sock_str = missing_sock.to_str().unwrap();

    for args in [
        vec!["codex", "app-server", "turn", "events", "--socket", sock_str, "--thread", ""],
        vec![
            "codex", "app-server", "turn", "events", "--socket", sock_str, "--thread", "thr-1", "--limit", "0",
        ],
        vec![
            "codex", "app-server", "turn", "events", "--socket", sock_str, "--thread", "thr-1", "--timeout-ms", "5",
        ],
    ] {
        let out = run_harnctl(dir.path(), &args);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("invalid --"),
            "expected argument validation error before socket access, got: {stderr}"
        );
    }
}

#[test]
fn thread_settings_preserves_full_resume_response_and_enforces_safety_guards() {
    let dir = TempDir::new("thread-settings");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    let resume_payload = json!({
        "thread": {
            "id": "thr-set-1",
            "ephemeral": false,
            "status": { "type": "idle" },
            "source": {
                "subAgent": {
                    "thread_spawn": {
                        "parent_thread_id": "thr-parent-1",
                        "depth": 1,
                        "agent_nickname": "Scout",
                        "agent_role": "worker"
                    }
                }
            },
            "path": "/tmp/mock/rollout.jsonl",
            "agentNickname": "Scout",
            "agentRole": "worker",
            "canAcceptDirectInput": true,
            "createdAt": 0,
            "turns": [],
            "extraThreadField": "kept"
        },
        "model": "gpt-5.4",
        "modelProvider": "local_mock",
        "cwd": "/tmp/mock-proj",
        "approvalPolicy": "never",
        "sandbox": { "type": "readOnly" },
        "serviceTier": null,
        "approvalsReviewer": "user",
        "disabledPluginIds": ["plugin-a"],
        "instructionSources": ["/tmp/mock-proj/AGENTS.md"],
        "activePermissionProfile": { "id": ":workspace", "extends": null },
        "collaborationMode": {
            "mode": "default",
            "settings": {
                "model": "gpt-5.4",
                "reasoning_effort": null,
                "developer_instructions": null
            }
        },
        "multiAgentMode": "explicitRequestOnly",
        "turnsBackwardsCursor": "cur-turns",
        "itemsBackwardsCursor": "cur-items",
        "itemsRevision": "rev-1",
        "extraResumeField": 42
    });
    let expected_reply = resume_payload.clone();

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);

        let read_req = read_json(&mut ws);
        assert_eq!(read_req["method"], "thread/read");
        assert_eq!(read_req["params"], json!({ "threadId": "thr-set-1", "includeTurns": false }));
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "id": "thr-set-1",
                        "ephemeral": false,
                        "status": { "type": "idle" }
                    }
                }
            }),
        );

        let resume_req = read_json(&mut ws);
        assert_eq!(resume_req["method"], "thread/resume");
        assert_eq!(
            resume_req["params"],
            json!({ "threadId": "thr-set-1", "excludeTurns": true })
        );
        write_json(&mut ws, &json!({ "id": resume_req["id"], "result": expected_reply }));

        handle_unsubscribe(&mut ws, "thr-set-1");
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "thread",
            "settings",
            "--socket",
            &sock_str,
            "--thread",
            "thr-set-1",
        ],
    );
    server.join().expect("server thread");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse stdout json");
    assert_eq!(
        payload["meta"],
        json!({
            "harness": "codex",
            "namespace": "app-server",
            "binding": "session.thread.resume",
            "implementation": "daemon",
            "outcome": "observed"
        })
    );
    let res = &payload["result"];
    assert_eq!(res["thread_id"], "thr-set-1");
    assert_eq!(res["model"], "gpt-5.4");
    assert_eq!(res["model_provider"], "local_mock");
    assert!(res["reasoning_effort"].is_null());
    assert_eq!(res["cwd"], "/tmp/mock-proj");
    assert_eq!(res["approval_policy"], "never");
    assert_eq!(res["sandbox"], json!({ "type": "readOnly" }));
    assert_eq!(
        res["subscription"],
        json!({ "method": "thread/resume", "exclude_turns": true, "unsubscribed": true })
    );
    assert_eq!(res["response"], resume_payload);
    assert!(res["response"].get("reasoningEffort").is_none());
    assert_eq!(res["response"].get("serviceTier"), Some(&Value::Null));
    assert_eq!(res["response"]["thread"]["createdAt"], 0);
    assert_eq!(res["response"]["thread"]["extraThreadField"], "kept");
    assert_eq!(res["response"]["extraResumeField"], 42);
}

#[test]
fn thread_settings_refuses_unloaded_thread_and_unsubscribes_on_invalid_resume_response() {
    let dir = TempDir::new("thread-settings-err");
    write_fake_codex(dir.path(), "0.179.0");

    // 1. Unloaded thread must fail closed before calling thread/resume.
    let sock_cold = dir.path().join("cold.sock");
    let saw_resume = Arc::new(AtomicBool::new(false));
    let saw_resume_srv = Arc::clone(&saw_resume);
    let srv_cold = spawn_mock_ws_server(&sock_cold, move |mut ws| {
        handle_initialize(&mut ws);
        let read_req = read_json(&mut ws);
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
        for frame in collect_remaining_text_frames(&mut ws) {
            if frame.contains("thread/resume") {
                saw_resume_srv.store(true, Ordering::SeqCst);
            }
        }
    });
    let out_cold = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "thread",
            "settings",
            "--socket",
            sock_cold.to_str().unwrap(),
            "--thread",
            "thr-cold",
        ],
    );
    srv_cold.join().expect("cold server");
    assert!(!out_cold.status.success());
    assert!(out_cold.stdout.is_empty());
    assert!(!saw_resume.load(Ordering::SeqCst));

    // 2. Mismatched thread/resume response still unsubscribes and fails closed.
    let sock_bad = dir.path().join("bad.sock");
    let saw_unsub = Arc::new(AtomicBool::new(false));
    let saw_unsub_srv = Arc::clone(&saw_unsub);
    let srv_bad = spawn_mock_ws_server(&sock_bad, move |mut ws| {
        handle_initialize(&mut ws);
        let read_req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "id": "thr-want",
                        "ephemeral": false,
                        "status": { "type": "idle" }
                    }
                }
            }),
        );
        let resume_req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": resume_req["id"],
                "result": {
                    "thread": { "id": "thr-other" },
                    "model": "gpt-5.4",
                    "modelProvider": "local_mock",
                    "cwd": "/tmp",
                    "approvalPolicy": "never",
                    "sandbox": { "type": "readOnly" }
                }
            }),
        );
        let unsub_req = read_json(&mut ws);
        if unsub_req["method"] == "thread/unsubscribe" && unsub_req["params"]["threadId"] == "thr-want" {
            saw_unsub_srv.store(true, Ordering::SeqCst);
        }
        write_json(
            &mut ws,
            &json!({ "id": unsub_req["id"], "result": { "status": "unsubscribed" } }),
        );
    });
    let out_bad = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "thread",
            "settings",
            "--socket",
            sock_bad.to_str().unwrap(),
            "--thread",
            "thr-want",
        ],
    );
    srv_bad.join().expect("bad server");
    assert!(!out_bad.status.success());
    assert!(out_bad.stdout.is_empty());
    assert!(saw_unsub.load(Ordering::SeqCst));
}
