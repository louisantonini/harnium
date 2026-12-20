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
            "hc-st-{prefix}-{}-{n}-{:x}",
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

#[test]
fn turn_status_observes_active_turn_and_flags_read_only() {
    let dir = TempDir::new("active");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);

        let read_req = read_json(&mut ws);
        assert_eq!(read_req["method"], "thread/read");
        assert_eq!(
            read_req["params"],
            json!({
                "threadId": "thr-active-1",
                "includeTurns": false
            })
        );
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "id": "thr-active-1",
                        "ephemeral": false,
                        "canAcceptDirectInput": false,
                        "parentThreadId": "parent",
                        "attachedToThreadId": "owner",
                        "status": {
                            "type": "active",
                            "activeFlags": ["waitingOnApproval"]
                        }
                    }
                }
            }),
        );

        let turns_req = read_json(&mut ws);
        assert_eq!(turns_req["method"], "thread/turns/list");
        assert_eq!(
            turns_req["params"],
            json!({
                "threadId": "thr-active-1",
                "limit": 1,
                "sortDirection": "desc",
                "itemsView": "notLoaded"
            })
        );
        write_json(
            &mut ws,
            &json!({
                "id": turns_req["id"],
                "result": {
                    "data": [{
                        "id": "turn-42",
                        "status": "inProgress",
                        "items": [],
                        "itemsView": "notLoaded"
                    }],
                    "nextCursor": null,
                    "backwardsCursor": null
                }
            }),
        );
        let _ = ws.close(None);
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "turn",
            "status",
            "--socket",
            &sock_str,
            "--thread",
            "thr-active-1",
        ],
    );
    server.join().expect("server thread");

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse stdout json");
    assert_eq!(
        body["meta"],
        json!({
            "harness": "codex",
            "namespace": "app-server", "binding": "protocol.turn.status",
            "implementation": "daemon",
            "outcome": "observed"
        })
    );
    assert_eq!(body["result"]["thread_id"], "thr-active-1");
    assert_eq!(body["result"]["loaded"], true);
    assert_eq!(body["result"]["ephemeral"], false);
    assert_eq!(body["result"]["can_accept_direct_input"], false);
    assert_eq!(body["result"]["parent_thread_id"], "parent");
    assert_eq!(body["result"]["attached_to_thread_id"], "owner");
    assert_eq!(body["result"]["thread_status"], "active");
    assert_eq!(body["result"]["active"], true);
    assert_eq!(body["result"]["active_flags"], json!(["waitingOnApproval"]));
    assert_eq!(
        body["result"]["active_turn"],
        json!({ "id": "turn-42", "status": "inProgress" })
    );
    assert_eq!(
        body["result"]["latest_turn"],
        json!({ "id": "turn-42", "status": "inProgress" })
    );
    assert_eq!(body["result"]["daemon"]["version"], "0.179.0");

    let trace: Value =
        serde_json::from_str(std::str::from_utf8(&out.stderr).unwrap().trim()).expect("trace json");
    assert_eq!(trace, body["meta"]);
}

#[test]
fn turn_status_handles_idle_unmaterialized_and_not_loaded_without_resume() {
    // 1. Idle thread with no rollout materialized yet.
    let dir = TempDir::new("idle-unmat");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        let read_req = read_json(&mut ws);
        assert_eq!(read_req["method"], "thread/read");
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "id": "thr-idle-1",
                        "ephemeral": false,
                        "status": { "type": "idle" }
                    }
                }
            }),
        );
        let turns_req = read_json(&mut ws);
        assert_eq!(turns_req["method"], "thread/turns/list");
        write_json(
            &mut ws,
            &json!({
                "id": turns_req["id"],
                "error": {
                    "code": -32600,
                    "message": "thread thr-idle-1 is not materialized yet; thread/turns/list is unavailable before first user message"
                }
            }),
        );
        let _ = ws.close(None);
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "status",
            "--socket",
            &sock_str,
            "--thread",
            "thr-idle-1",
        ],
    );
    server.join().expect("server thread");
    assert!(out.status.success());
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse stdout json");
    assert_eq!(body["result"]["loaded"], true);
    assert_eq!(body["result"]["thread_status"], "idle");
    assert_eq!(body["result"]["active"], false);
    assert_eq!(body["result"]["active_turn"], Value::Null);
    assert_eq!(body["result"]["latest_turn"], Value::Null);

    // 2. Not-loaded persisted thread: must NOT call thread/turns/list or thread/resume.
    let dir2 = TempDir::new("not-loaded");
    write_fake_codex(dir2.path(), "0.179.0");
    let sock2 = dir2.path().join("daemon.sock");
    let sock2_str = sock2.to_str().unwrap().to_owned();
    let extra_rpc = Arc::new(AtomicBool::new(false));
    let extra_flag = Arc::clone(&extra_rpc);

    let server2 = spawn_mock_ws_server(&sock2, move |mut ws| {
        handle_initialize(&mut ws);
        let read_req = read_json(&mut ws);
        assert_eq!(read_req["method"], "thread/read");
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "id": "thr-unloaded-1",
                        "ephemeral": false,
                        "status": { "type": "notLoaded" }
                    }
                }
            }),
        );
        // Client must close without sending any follow-up RPC (no resume, no turns/list).
        if let Ok(Message::Text(_)) = ws.read() {
            extra_flag.store(true, Ordering::SeqCst);
        }
    });

    let out2 = run_harnctl(
        dir2.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "status",
            "--socket",
            &sock2_str,
            "--thread",
            "thr-unloaded-1",
        ],
    );
    server2.join().expect("server2 thread");
    assert!(out2.status.success());
    assert!(
        !extra_rpc.load(Ordering::SeqCst),
        "notLoaded thread must not trigger follow-up RPCs"
    );
    let body2: Value = serde_json::from_slice(&out2.stdout).expect("parse stdout json");
    assert_eq!(body2["result"]["loaded"], false);
    assert_eq!(body2["result"]["thread_status"], "notLoaded");
    assert_eq!(body2["result"]["active"], false);
    assert_eq!(body2["result"]["active_turn"], Value::Null);
    assert_eq!(body2["result"]["latest_turn"], Value::Null);
}

#[test]
fn turn_status_handles_ephemeral_thread_without_turns_list() {
    let dir = TempDir::new("ephemeral");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();
    let extra_rpc = Arc::new(AtomicBool::new(false));
    let extra_flag = Arc::clone(&extra_rpc);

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
                        "id": "thr-eph-1",
                        "ephemeral": true,
                        "status": {
                            "type": "active",
                            "activeFlags": []
                        }
                    }
                }
            }),
        );
        if let Ok(Message::Text(_)) = ws.read() {
            extra_flag.store(true, Ordering::SeqCst);
        }
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "status",
            "--socket",
            &sock_str,
            "--thread",
            "thr-eph-1",
        ],
    );
    server.join().expect("server thread");
    assert!(out.status.success());
    assert!(
        !extra_rpc.load(Ordering::SeqCst),
        "ephemeral thread must not call thread/turns/list"
    );
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse stdout json");
    assert_eq!(body["result"]["loaded"], true);
    assert_eq!(body["result"]["ephemeral"], true);
    assert_eq!(body["result"]["thread_status"], "active");
    assert_eq!(body["result"]["active"], true);
    assert_eq!(body["result"]["active_turn"], Value::Null);
    assert_eq!(body["result"]["latest_turn"], Value::Null);
}

#[test]
fn turn_status_rejects_mismatched_thread_id_and_invalid_inputs_before_connecting() {
    let dir = TempDir::new("mismatch");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        let read_req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "id": "thr-different",
                        "ephemeral": false,
                        "status": { "type": "idle" }
                    }
                }
            }),
        );
        let _ = ws.close(None);
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "status",
            "--socket",
            &sock_str,
            "--thread",
            "thr-expected",
        ],
    );
    server.join().expect("server thread");
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("mismatched thread ID"), "{stderr}");

    // Invalid thread IDs must fail before connecting to any socket.
    let missing_sock = dir.path().join("never-touched.sock");
    let missing_str = missing_sock.to_str().unwrap();
    for bad_thread in ["", " ", "thr 1", "thr\n1"] {
        let bad = run_harnctl(
            dir.path(),
            &[
                "codex",
                "app-server",
                "turn",
                "status",
                "--socket",
                missing_str,
                "--thread",
                bad_thread,
            ],
        );
        assert!(!bad.status.success(), "{bad_thread:?}");
        assert!(bad.stdout.is_empty());
        let err = String::from_utf8_lossy(&bad.stderr);
        assert!(err.contains("invalid --thread"), "{err}");
    }
}
