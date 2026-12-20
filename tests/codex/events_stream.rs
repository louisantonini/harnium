use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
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
            "hc-evs-{prefix}-{}-{n}-{:x}",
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

fn spawn_harnctl_stream(bin_dir: &Path, args: &[&str]) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_harnctl"))
        .env_clear()
        .env("PATH", bin_dir)
        .env("HOME", bin_dir)
        .env("CODEX_HOME", bin_dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn harnctl")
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

fn handle_turns_list(ws: &mut WebSocket<UnixStream>, thread_id: &str, turn_id: &str, status: &str) {
    let req = read_json(ws);
    assert_eq!(req["method"], "thread/turns/list");
    assert_eq!(req["params"]["threadId"], thread_id);
    assert_eq!(req["params"]["limit"], 1);
    assert_eq!(req["params"]["sortDirection"], "desc");
    assert_eq!(req["params"]["itemsView"], "notLoaded");
    write_json(
        ws,
        &json!({
            "id": req["id"],
            "result": {
                "data": [{
                    "id": turn_id,
                    "status": status,
                    "items": [],
                    "itemsView": "notLoaded"
                }],
                "nextCursor": null
            }
        }),
    );
}

fn handle_active_attach(
    ws: &mut WebSocket<UnixStream>,
    thread_id: &str,
    turn_id: &str,
    pre_read_notif: Option<&Value>,
    attach_notif: Option<&Value>,
) {
    let read_req = read_json(ws);
    assert_eq!(read_req["method"], "thread/read");
    assert_eq!(read_req["params"]["threadId"], thread_id);
    assert_eq!(read_req["params"]["includeTurns"], false);
    if let Some(notif) = pre_read_notif {
        write_json(ws, notif);
    }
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

    handle_turns_list(ws, thread_id, turn_id, "inProgress");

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
    assert_eq!(
        params.len(),
        2,
        "thread/resume must not pass config overrides"
    );
    if let Some(notif) = attach_notif {
        write_json(ws, notif);
    }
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

    handle_turns_list(ws, thread_id, turn_id, "inProgress");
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
fn turn_events_stream_delivers_live_ndjson_before_terminal_and_filters_strictly() {
    let dir = TempDir::new("live");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();
    let trace_path = dir.path().join("trace.jsonl");
    fs::write(&trace_path, "").expect("create trace file");

    let gate = Arc::new(AtomicBool::new(false));
    let gate_srv = Arc::clone(&gate);

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        handle_active_attach(&mut ws, "thr-live", "turn-1", None, None);

        // Non-thread global notification (must be ignored).
        write_json(
            &mut ws,
            &json!({ "method": "skills/changed", "params": {} }),
        );
        // Other thread notification (must be ignored).
        write_json(
            &mut ws,
            &json!({
                "method": "item/agentMessage/delta",
                "params": { "threadId": "thr-other", "turnId": "turn-1", "itemId": "i0", "delta": "wrong-thread" }
            }),
        );
        // Other turn notification on target thread (must be ignored).
        write_json(
            &mut ws,
            &json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-live",
                    "turn": { "id": "turn-0", "status": "completed", "items": [] }
                }
            }),
        );

        // Live event 1: arrives BEFORE gate opens.
        write_json(
            &mut ws,
            &json!({
                "method": "item/started",
                "params": {
                    "threadId": "thr-live",
                    "turnId": "turn-1",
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
                    "delta": "first-"
                }
            }),
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !gate_srv.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for client live read"
            );
            thread::sleep(Duration::from_millis(10));
        }

        write_json(
            &mut ws,
            &json!({
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": "thr-live",
                    "turnId": "turn-1",
                    "itemId": "item-1",
                    "delta": "second"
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
                    "item": { "id": "item-1", "type": "agentMessage", "text": "first-second" }
                }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-live",
                    "turn": { "id": "turn-1", "status": "completed", "items": [] }
                }
            }),
        );

        handle_unsubscribe(&mut ws, "thr-live");
    });

    let trace_arg = format!("--trace={}", trace_path.display());
    let mut child = spawn_harnctl_stream(
        dir.path(),
        &[
            "codex", &trace_arg, "app-server", "turn", "events", "stream", "--socket", &sock_str, "--thread",
            "thr-live", "--turn", "turn-1",
        ],
    );
    let stdout = child.stdout.take().expect("child stdout");
    let mut reader = BufReader::new(stdout);

    // Read the first two live events BEFORE opening the server gate to prove incremental streaming.
    let mut line1 = String::new();
    reader.read_line(&mut line1).expect("read line 1");
    let rec1: Value = serde_json::from_str(&line1).expect("parse line 1");
    assert_eq!(rec1["meta"]["binding"], "protocol.turn.events.stream");
    assert_eq!(rec1["meta"]["outcome"], "observed");
    assert_eq!(rec1["result"]["seq"], 1);
    assert_eq!(rec1["result"]["method"], "item/started");

    let mut line2 = String::new();
    reader.read_line(&mut line2).expect("read line 2");
    let rec2: Value = serde_json::from_str(&line2).expect("parse line 2");
    assert_eq!(rec2["result"]["seq"], 2);
    assert_eq!(rec2["result"]["delta"], "first-");
    assert!(
        child.try_wait().expect("try_wait").is_none(),
        "child must still be streaming"
    );

    gate.store(true, Ordering::SeqCst);

    let mut rest = Vec::new();
    for line in reader.lines() {
        let line = line.expect("read rest line");
        if !line.trim().is_empty() {
            rest.push(serde_json::from_str::<Value>(&line).expect("parse rest line"));
        }
    }
    let status = child.wait().expect("wait child");
    server.join().expect("server thread");
    assert!(status.success(), "stream exited with {status:?}");
    assert_eq!(rest.len(), 3, "rest: {rest:?}");
    assert_eq!(rest[0]["result"]["seq"], 3);
    assert_eq!(rest[0]["result"]["delta"], "second");
    assert_eq!(rest[1]["result"]["seq"], 4);
    assert_eq!(rest[1]["result"]["method"], "item/completed");
    assert_eq!(rest[2]["result"]["seq"], 5);
    assert_eq!(rest[2]["result"]["method"], "turn/completed");
    assert_eq!(rest[2]["result"]["status"], "completed");

    let trace_raw = fs::read_to_string(&trace_path).expect("read trace");
    let trace_lines: Vec<Value> = trace_raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("parse trace json"))
        .collect();
    assert_eq!(
        trace_lines,
        vec![json!({
            "harness": "codex",
            "namespace": "app-server", "binding": "protocol.turn.events.stream",
            "implementation": "daemon",
            "outcome": "streamed"
        })]
    );
}

#[test]
fn turn_events_stream_drains_preread_and_preserves_attachment_order() {
    let dir = TempDir::new("order");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    let pre_read_noise = json!({
        "method": "item/agentMessage/delta",
        "params": { "threadId": "thr-order", "turnId": "turn-1", "itemId": "i0", "delta": "stale-pre-sub" }
    });
    let attach_buffered = json!({
        "method": "item/agentMessage/delta",
        "params": { "threadId": "thr-order", "turnId": "turn-1", "itemId": "i1", "delta": "attached-1" }
    });

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        handle_active_attach(
            &mut ws,
            "thr-order",
            "turn-1",
            Some(&pre_read_noise),
            Some(&attach_buffered),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "item/agentMessage/delta",
                "params": { "threadId": "thr-order", "turnId": "turn-1", "itemId": "i1", "delta": "live-2" }
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "turn/completed",
                "params": { "threadId": "thr-order", "turn": { "id": "turn-1", "status": "completed", "items": [] } }
            }),
        );
        handle_unsubscribe(&mut ws, "thr-order");
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "events",
            "stream",
            "--socket",
            &sock_str,
            "--thread",
            "thr-order",
            "--turn",
            "turn-1",
        ],
    );
    server.join().expect("server thread");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let events: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["result"].clone())
        .collect();
    assert_eq!(events.len(), 3, "events: {events:?}");
    assert_eq!(events[0]["seq"], 1);
    assert_eq!(events[0]["delta"], "attached-1");
    assert_eq!(events[1]["seq"], 2);
    assert_eq!(events[1]["delta"], "live-2");
    assert_eq!(events[2]["seq"], 3);
    assert_eq!(events[2]["method"], "turn/completed");
}

#[test]
fn turn_events_stream_handles_error_failed_interrupted_and_status_idle_before_completed() {
    for (terminal_status, emit_error, emit_idle_before) in
        [("failed", true, false), ("interrupted", false, true)]
    {
        let dir = TempDir::new("term");
        write_fake_codex(dir.path(), "0.179.0");
        let sock = dir.path().join("daemon.sock");
        let sock_str = sock.to_str().unwrap().to_owned();
        let status_owned = terminal_status.to_owned();

        let server = spawn_mock_ws_server(&sock, move |mut ws| {
            handle_initialize(&mut ws);
            handle_active_attach(&mut ws, "thr-term", "turn-1", None, None);
            if emit_error {
                write_json(
                    &mut ws,
                    &json!({
                        "method": "error",
                        "params": {
                            "threadId": "thr-term",
                            "turnId": "turn-1",
                            "willRetry": false,
                            "error": { "message": "upstream model error" }
                        }
                    }),
                );
            }
            if emit_idle_before {
                // Codex note_turn_completed emits thread/status/changed(idle) before turn/completed.
                write_json(
                    &mut ws,
                    &json!({
                        "method": "thread/status/changed",
                        "params": {
                            "threadId": "thr-term",
                            "status": { "type": "idle" }
                        }
                    }),
                );
            }
            write_json(
                &mut ws,
                &json!({
                    "method": "turn/completed",
                    "params": {
                        "threadId": "thr-term",
                        "turn": { "id": "turn-1", "status": status_owned, "items": [] }
                    }
                }),
            );
            handle_unsubscribe(&mut ws, "thr-term");
        });

        let out = run_harnctl(
            dir.path(),
            &[
                "codex", "app-server", "turn", "events", "stream", "--socket", &sock_str, "--thread", "thr-term",
                "--turn", "turn-1",
            ],
        );
        server.join().expect("server thread");
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let events: Vec<Value> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str::<Value>(l).unwrap()["result"].clone())
            .collect();
        if emit_error {
            assert_eq!(events.len(), 2);
            assert_eq!(events[0]["method"], "error");
            assert_eq!(events[1]["method"], "turn/completed");
            assert_eq!(events[1]["status"], "failed");
        } else {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["method"], "turn/completed");
            assert_eq!(events[0]["status"], "interrupted");
        }
    }
}

#[test]
fn turn_events_stream_fails_closed_when_not_loaded_idle_wrong_turn_or_completed_during_attach() {
    // 1. notLoaded refuses without calling thread/resume.
    {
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
                    "result": { "thread": { "id": "thr-cold", "ephemeral": false, "status": { "type": "notLoaded" } } }
                }),
            );
            while let Ok(frame) = ws.read() {
                if let Message::Text(ref t) = frame
                    && t.contains("thread/resume")
                {
                    resume_called_srv.store(true, Ordering::SeqCst);
                } else if matches!(frame, Message::Close(_)) {
                    break;
                }
            }
        });

        let out = run_harnctl(
            dir.path(),
            &[
                "codex", "app-server", "turn", "events", "stream", "--socket", &sock_str, "--thread", "thr-cold",
                "--turn", "turn-1",
            ],
        );
        server.join().unwrap();
        assert!(!out.status.success());
        assert!(!resume_called.load(Ordering::SeqCst));
        assert!(String::from_utf8_lossy(&out.stderr).contains("not loaded"));
    }

    // 2. idle thread refuses without calling thread/resume.
    {
        let dir = TempDir::new("idle");
        write_fake_codex(dir.path(), "0.179.0");
        let sock = dir.path().join("daemon.sock");
        let sock_str = sock.to_str().unwrap().to_owned();
        let resume_called = Arc::new(AtomicBool::new(false));
        let resume_called_srv = Arc::clone(&resume_called);

        let server = spawn_mock_ws_server(&sock, move |mut ws| {
            handle_initialize(&mut ws);
            let read_req = read_json(&mut ws);
            write_json(
                &mut ws,
                &json!({
                    "id": read_req["id"],
                    "result": { "thread": { "id": "thr-idle", "ephemeral": false, "status": { "type": "idle" } } }
                }),
            );
            while let Ok(frame) = ws.read() {
                if let Message::Text(ref t) = frame
                    && t.contains("thread/resume")
                {
                    resume_called_srv.store(true, Ordering::SeqCst);
                } else if matches!(frame, Message::Close(_)) {
                    break;
                }
            }
        });

        let out = run_harnctl(
            dir.path(),
            &[
                "codex", "app-server", "turn", "events", "stream", "--socket", &sock_str, "--thread", "thr-idle",
                "--turn", "turn-1",
            ],
        );
        server.join().unwrap();
        assert!(!out.status.success());
        assert!(!resume_called.load(Ordering::SeqCst));
        assert!(String::from_utf8_lossy(&out.stderr).contains("not active"));
    }

    // 3. Wrong turn ID while a different turn is active refuses before thread/resume.
    {
        let dir = TempDir::new("wrongturn");
        write_fake_codex(dir.path(), "0.179.0");
        let sock = dir.path().join("daemon.sock");
        let sock_str = sock.to_str().unwrap().to_owned();
        let resume_called = Arc::new(AtomicBool::new(false));
        let resume_called_srv = Arc::clone(&resume_called);

        let server = spawn_mock_ws_server(&sock, move |mut ws| {
            handle_initialize(&mut ws);
            let read_req = read_json(&mut ws);
            write_json(
                &mut ws,
                &json!({
                    "id": read_req["id"],
                    "result": { "thread": { "id": "thr-wrong", "ephemeral": false, "status": { "type": "active", "activeFlags": [] } } }
                }),
            );
            handle_turns_list(&mut ws, "thr-wrong", "turn-2", "inProgress");
            while let Ok(frame) = ws.read() {
                if let Message::Text(ref t) = frame
                    && t.contains("thread/resume")
                {
                    resume_called_srv.store(true, Ordering::SeqCst);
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
                "stream",
                "--socket",
                &sock_str,
                "--thread",
                "thr-wrong",
                "--turn",
                "turn-1",
            ],
        );
        server.join().unwrap();
        assert!(!out.status.success());
        assert!(!resume_called.load(Ordering::SeqCst));
        assert!(String::from_utf8_lossy(&out.stderr).contains("not active"));
    }

    // 4. Attach race: active at preflight, completed before thread/resume subscribed -> fails closed without hanging.
    {
        let dir = TempDir::new("race");
        write_fake_codex(dir.path(), "0.179.0");
        let sock = dir.path().join("daemon.sock");
        let sock_str = sock.to_str().unwrap().to_owned();

        let server = spawn_mock_ws_server(&sock, move |mut ws| {
            handle_initialize(&mut ws);
            let read_req = read_json(&mut ws);
            write_json(
                &mut ws,
                &json!({
                    "id": read_req["id"],
                    "result": { "thread": { "id": "thr-race", "ephemeral": false, "status": { "type": "active", "activeFlags": [] } } }
                }),
            );
            handle_turns_list(&mut ws, "thr-race", "turn-1", "inProgress");
            let resume_req = read_json(&mut ws);
            assert_eq!(resume_req["method"], "thread/resume");
            write_json(
                &mut ws,
                &json!({
                    "id": resume_req["id"],
                    "result": { "thread": { "id": "thr-race", "ephemeral": false, "status": { "type": "idle" } } }
                }),
            );
            handle_turns_list(&mut ws, "thr-race", "turn-1", "completed");
            handle_unsubscribe(&mut ws, "thr-race");
        });

        let out = run_harnctl(
            dir.path(),
            &[
                "codex", "app-server", "turn", "events", "stream", "--socket", &sock_str, "--thread", "thr-race",
                "--turn", "turn-1",
            ],
        );
        server.join().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("not active"));
    }
}

#[test]
fn turn_events_stream_fails_closed_on_disconnect_thread_closed_and_timeout() {
    // 1. Mid-stream WebSocket disconnect after 1 delta.
    {
        let dir = TempDir::new("disc");
        write_fake_codex(dir.path(), "0.179.0");
        let sock = dir.path().join("daemon.sock");
        let sock_str = sock.to_str().unwrap().to_owned();
        let trace_path = dir.path().join("trace.jsonl");
        fs::write(&trace_path, "").unwrap();

        let server = spawn_mock_ws_server(&sock, move |mut ws| {
            handle_initialize(&mut ws);
            handle_active_attach(&mut ws, "thr-disc", "turn-1", None, None);
            write_json(
                &mut ws,
                &json!({
                    "method": "item/agentMessage/delta",
                    "params": { "threadId": "thr-disc", "turnId": "turn-1", "itemId": "i1", "delta": "partial" }
                }),
            );
            let _ = ws.close(None);
        });

        let trace_arg = format!("--trace={}", trace_path.display());
        let out = run_harnctl(
            dir.path(),
            &[
                "codex", &trace_arg, "app-server", "turn", "events", "stream", "--socket", &sock_str, "--thread",
                "thr-disc", "--turn", "turn-1",
            ],
        );
        server.join().unwrap();
        assert!(!out.status.success());
        let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["result"]["delta"], "partial");
        assert!(String::from_utf8_lossy(&out.stderr).contains("closed socket"));
        let trace: Value =
            serde_json::from_str(fs::read_to_string(&trace_path).unwrap().trim()).unwrap();
        assert_eq!(trace["outcome"], "unknown");
    }

    // 2. thread/closed before turn/completed.
    {
        let dir = TempDir::new("closed");
        write_fake_codex(dir.path(), "0.179.0");
        let sock = dir.path().join("daemon.sock");
        let sock_str = sock.to_str().unwrap().to_owned();

        let server = spawn_mock_ws_server(&sock, move |mut ws| {
            handle_initialize(&mut ws);
            handle_active_attach(&mut ws, "thr-closed", "turn-1", None, None);
            write_json(
                &mut ws,
                &json!({
                    "method": "thread/closed",
                    "params": { "threadId": "thr-closed" }
                }),
            );
        });

        let out = run_harnctl(
            dir.path(),
            &[
                "codex",
                "app-server",
                "turn",
                "events",
                "stream",
                "--socket",
                &sock_str,
                "--thread",
                "thr-closed",
                "--turn",
                "turn-1",
            ],
        );
        server.join().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("closed thread"));
    }

    // 3. Explicit --timeout-ms expires before terminal completion.
    {
        let dir = TempDir::new("tout");
        write_fake_codex(dir.path(), "0.179.0");
        let sock = dir.path().join("daemon.sock");
        let sock_str = sock.to_str().unwrap().to_owned();

        let server = spawn_mock_ws_server(&sock, move |mut ws| {
            handle_initialize(&mut ws);
            handle_active_attach(&mut ws, "thr-tout", "turn-1", None, None);
            handle_unsubscribe(&mut ws, "thr-tout");
        });

        let out = run_harnctl(
            dir.path(),
            &[
                "codex",
                "app-server",
                "turn",
                "events",
                "stream",
                "--socket",
                &sock_str,
                "--thread",
                "thr-tout",
                "--turn",
                "turn-1",
                "--timeout-ms",
                "80",
            ],
        );
        server.join().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("timed out"));
    }
}

#[test]
fn turn_events_stream_aborts_passively_without_replying_to_server_request() {
    let dir = TempDir::new("srvreq");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();
    let unexpected_frames = Arc::new(Mutex::new(Vec::<String>::new()));
    let unexpected_frames_srv = Arc::clone(&unexpected_frames);

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        handle_active_attach(&mut ws, "thr-req", "turn-1", None, None);
        write_json(
            &mut ws,
            &json!({
                "id": 77,
                "method": "item/commandExecution/requestApproval",
                "params": { "threadId": "thr-req", "turnId": "turn-1", "itemId": "i1" }
            }),
        );
        let mut frames = Vec::new();
        while let Ok(frame) = ws.read() {
            match frame {
                Message::Text(text) => frames.push(text.to_string()),
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => continue,
                _ => {}
            }
        }
        *unexpected_frames_srv.lock().unwrap() = frames;
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "events",
            "stream",
            "--socket",
            &sock_str,
            "--thread",
            "thr-req",
            "--turn",
            "turn-1",
            "--timeout-ms",
            "1000",
        ],
    );
    server.join().unwrap();
    assert!(!out.status.success());
    assert!(
        unexpected_frames.lock().unwrap().is_empty(),
        "passive stream observer must never send frames after server request"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("aborted passively"));
}

#[test]
fn turn_events_stream_rejects_invalid_args_and_handles_stdout_disconnect() {
    let dir = TempDir::new("args");
    write_fake_codex(dir.path(), "0.179.0");
    let missing_sock = dir.path().join("missing.sock");
    let missing_str = missing_sock.to_str().unwrap();

    for args in [
        vec![
            "codex",
            "app-server",
            "turn",
            "events",
            "stream",
            "--socket",
            missing_str,
            "--thread",
            "thr-1",
        ],
        vec![
            "codex",
            "app-server",
            "turn",
            "events",
            "stream",
            "--socket",
            missing_str,
            "--thread",
            "thr-1",
            "--turn",
            "",
        ],
        vec![
            "codex",
            "app-server",
            "turn",
            "events",
            "stream",
            "--socket",
            missing_str,
            "--thread",
            "thr-1",
            "--turn",
            "t 1",
        ],
        vec![
            "codex",
            "app-server",
            "turn",
            "events",
            "stream",
            "--socket",
            missing_str,
            "--thread",
            "thr-1",
            "--turn",
            "t1",
            "--timeout-ms",
            "5",
        ],
    ] {
        let out = run_harnctl(dir.path(), &args);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("invalid --")
                || stderr.contains("required arguments were not provided"),
            "unexpected stderr: {stderr}"
        );
    }

    // Also verify broken stdout pipe causes clean prompt exit instead of hanging.
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();
    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        handle_active_attach(&mut ws, "thr-pipe", "turn-1", None, None);
        // Drain unsubscribe or close from client.
        while let Ok(frame) = ws.read() {
            if let Message::Text(ref t) = frame
                && t.contains("thread/unsubscribe")
            {
                let req: Value = serde_json::from_str(t).unwrap();
                write_json(
                    &mut ws,
                    &json!({ "id": req["id"], "result": { "status": "unsubscribed" } }),
                );
            } else if matches!(frame, Message::Close(_)) {
                break;
            }
        }
    });

    let mut child = spawn_harnctl_stream(
        dir.path(),
        &[
            "codex", "app-server", "turn", "events", "stream", "--socket", &sock_str, "--thread", "thr-pipe",
            "--turn", "turn-1",
        ],
    );
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    thread::sleep(Duration::from_millis(100));
    drop(stdout);
    let status = child.wait().expect("wait child after stdout close");
    server.join().unwrap();
    assert!(!status.success());
    let mut err_buf = String::new();
    let _ = stderr.read_to_string(&mut err_buf);
    assert!(err_buf.contains("disconnected"), "stderr: {err_buf}");
}
