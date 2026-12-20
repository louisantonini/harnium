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
            "hc-ts-{prefix}-{}-{n}-{:x}",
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

fn assert_no_follow_up_rpc(ws: &mut WebSocket<UnixStream>) {
    loop {
        match ws.read() {
            Ok(Message::Close(_)) | Err(_) => return,
            Ok(Message::Ping(_) | Message::Pong(_)) => continue,
            Ok(Message::Text(text)) => {
                panic!("expected no follow-up RPC after guard failure, got: {text}");
            }
            Ok(other) => panic!("unexpected ws frame: {other:?}"),
        }
    }
}

#[test]
fn turn_start_guards_idle_thread_and_dispatches_exact_payload() {
    let dir = TempDir::new("ok");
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
                "threadId": "thr_idle_1",
                "includeTurns": false,
            })
        );
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "id": "thr_idle_1",
                        "ephemeral": false,
                        "status": { "type": "idle" }
                    }
                }
            }),
        );

        let start_req = read_json(&mut ws);
        assert_eq!(start_req["method"], "turn/start");
        assert_eq!(
            start_req["params"],
            json!({
                "threadId": "thr_idle_1",
                "input": [{
                    "type": "text",
                    "text": "run focused checks",
                    "text_elements": [],
                }],
                "clientUserMessageId": "msg_7",
            })
        );
        write_json(
            &mut ws,
            &json!({
                "id": start_req["id"],
                "result": {
                    "turn": {
                        "id": "turn_new_1",
                        "clientTurnId": null,
                        "rootTurnId": "turn_new_1",
                        "items": [],
                        "itemsView": "notLoaded",
                        "error": null,
                        "status": "inProgress",
                        "startedAt": null,
                        "completedAt": null,
                        "durationMs": null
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
            "--trace",
            "app-server",
            "turn",
            "start",
            "--socket",
            &sock_str,
            "--thread",
            "thr_idle_1",
            "--client-message-id",
            "msg_7",
            "run focused checks",
        ],
    );
    server.join().expect("join mock server");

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
            "namespace": "app-server", "binding": "protocol.turn.start",
            "implementation": "daemon",
            "outcome": "dispatched",
        })
    );
    assert_eq!(body["result"]["thread_id"], "thr_idle_1");
    assert_eq!(body["result"]["turn_id"], "turn_new_1");
    assert_eq!(body["result"]["root_turn_id"], "turn_new_1");
    assert_eq!(body["result"]["status"], "inProgress");
    assert_eq!(
        body["result"]["response"],
        json!({
            "turn": {
                "id": "turn_new_1",
                "clientTurnId": null,
                "rootTurnId": "turn_new_1",
                "items": [],
                "itemsView": "notLoaded",
                "error": null,
                "status": "inProgress",
                "startedAt": null,
                "completedAt": null,
                "durationMs": null
            }
        })
    );
    assert_eq!(body["result"]["daemon"]["version"], "0.179.0");
    assert_eq!(
        PathBuf::from(body["result"]["daemon"]["socket"].as_str().unwrap()),
        fs::canonicalize(&sock).expect("canonicalize sock")
    );

    let trace: Value =
        serde_json::from_slice(&out.stderr).expect("trace receipt written to stderr");
    let mut expected = body["meta"].clone();
    expected["controls"] = json!([]);
    assert_eq!(trace, expected);
}

#[test]
fn turn_start_preserves_native_turn_fields_without_synthesizing_absent_keys() {
    let dir = TempDir::new("minimal");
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
                        "id": "thr_min_1",
                        "ephemeral": false,
                        "status": { "type": "idle" }
                    }
                }
            }),
        );

        let start_req = read_json(&mut ws);
        assert_eq!(start_req["method"], "turn/start");
        write_json(
            &mut ws,
            &json!({
                "id": start_req["id"],
                "result": {
                    "turn": {
                        "id": "turn_min_1",
                        "items": [{"id": "item_0", "type": "userMessage"}],
                        "status": "inProgress",
                        "clientTurnId": "client_42",
                        "startedAt": 1700000123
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
            "start",
            "--socket",
            &sock_str,
            "--thread",
            "thr_min_1",
            "minimal fields check",
        ],
    );
    server.join().expect("join mock server");

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse stdout json");
    let turn = body["result"]["response"]["turn"]
        .as_object()
        .expect("response.turn object");
    assert_eq!(
        turn,
        json!({
            "id": "turn_min_1",
            "items": [{"id": "item_0", "type": "userMessage"}],
            "status": "inProgress",
            "clientTurnId": "client_42",
            "startedAt": 1700000123
        })
        .as_object()
        .unwrap()
    );
    for absent_key in [
        "rootTurnId",
        "itemsView",
        "error",
        "completedAt",
        "durationMs",
    ] {
        assert!(
            !turn.contains_key(absent_key),
            "unexpectedly synthesized {absent_key}"
        );
    }
    assert_eq!(body["result"]["root_turn_id"], Value::Null);
}

#[test]
fn turn_start_rejects_active_thread_without_calling_turn_start() {
    let dir = TempDir::new("busy");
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
                        "id": "thr_busy_1",
                        "ephemeral": false,
                        "status": {
                            "type": "active",
                            "activeFlags": ["waitingOnApproval"]
                        }
                    }
                }
            }),
        );
        assert_no_follow_up_rpc(&mut ws);
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "start",
            "--socket",
            &sock_str,
            "--thread",
            "thr_busy_1",
            "should not steer",
        ],
    );
    server.join().expect("join mock server");

    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("already has an active turn"),
        "stderr: {stderr}"
    );
}

#[test]
fn turn_start_rejects_not_loaded_and_system_error_threads_without_mutating() {
    for (label, status_json, expected_msg) in [
        ("notloaded", json!({"type": "notLoaded"}), "not loaded"),
        ("syserr", json!({"type": "systemError"}), "systemError"),
    ] {
        let dir = TempDir::new(label);
        write_fake_codex(dir.path(), "0.179.0");
        let sock = dir.path().join("daemon.sock");
        let sock_str = sock.to_str().unwrap().to_owned();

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
                            "id": "thr_1",
                            "ephemeral": false,
                            "status": status_json
                        }
                    }
                }),
            );
            assert_no_follow_up_rpc(&mut ws);
        });

        let out = run_harnctl(
            dir.path(),
            &[
                "codex",
                "app-server",
                "turn",
                "start",
                "--socket",
                &sock_str,
                "--thread",
                "thr_1",
                "hello",
            ],
        );
        server.join().expect("join mock server");

        assert!(!out.status.success(), "{label}");
        assert!(out.stdout.is_empty(), "{label}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(expected_msg), "{label}: {stderr}");
    }
}

#[test]
fn turn_start_rejects_mismatched_thread_id_and_unexpected_turn_status() {
    // 1. Mismatched thread.id in thread/read fails before turn/start.
    {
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
                            "id": "thr_other",
                            "ephemeral": false,
                            "status": { "type": "idle" }
                        }
                    }
                }),
            );
            assert_no_follow_up_rpc(&mut ws);
        });

        let out = run_harnctl(
            dir.path(),
            &[
                "codex",
                "app-server",
                "turn",
                "start",
                "--socket",
                &sock_str,
                "--thread",
                "thr_expected",
                "hello",
            ],
        );
        server.join().expect("join mock server");

        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("mismatched thread ID"), "stderr: {stderr}");
    }

    // 2. Unexpected turn status in turn/start response fails closed.
    {
        let dir = TempDir::new("badstatus");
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
                            "id": "thr_1",
                            "ephemeral": false,
                            "status": { "type": "idle" }
                        }
                    }
                }),
            );
            let start_req = read_json(&mut ws);
            assert_eq!(start_req["method"], "turn/start");
            write_json(
                &mut ws,
                &json!({
                    "id": start_req["id"],
                    "result": {
                        "turn": {
                            "id": "turn_bad",
                            "status": "failed"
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
                "start",
                "--socket",
                &sock_str,
                "--thread",
                "thr_1",
                "hello",
            ],
        );
        server.join().expect("join mock server");

        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("unexpected status `failed`"),
            "stderr: {stderr}"
        );
    }
}

#[test]
fn turn_start_validates_locally_and_gates_version_before_connecting() {
    let dir = TempDir::new("local");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();
    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_clone = Arc::clone(&accepted);
    let listener = UnixListener::bind(&sock).expect("bind listener");
    listener
        .set_nonblocking(true)
        .expect("set listener nonblocking");
    let watcher = thread::spawn(move || {
        for _ in 0..40 {
            if listener.accept().is_ok() {
                accepted_clone.store(true, Ordering::SeqCst);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    });

    for bad_args in [
        vec!["codex", "app-server", "turn", "start", "--socket", &sock_str, "--thread", "thr_1", "   "],
        vec!["codex", "app-server", "turn", "start", "--socket", &sock_str, "--thread", "", "hello"],
        vec![
            "codex",
            "app-server",
            "turn",
            "start",
            "--socket",
            &sock_str,
            "--thread",
            "thr_1",
            "--client-message-id",
            "bad id",
            "hello",
        ],
    ] {
        let out = run_harnctl(dir.path(), &bad_args);
        assert!(!out.status.success(), "{bad_args:?}");
        assert!(out.stdout.is_empty(), "{bad_args:?}");
    }

    watcher.join().expect("join watcher");
    assert!(
        !accepted.load(Ordering::SeqCst),
        "invalid inputs must fail before connecting to daemon socket"
    );

    // Mismatched version fails before connecting.
    let vdir = TempDir::new("ver");
    write_fake_codex(vdir.path(), "0.178.0");
    let missing_sock = vdir.path().join("missing.sock");
    let out = run_harnctl(
        vdir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "start",
            "--socket",
            missing_sock.to_str().unwrap(),
            "--thread",
            "thr_1",
            "hello",
        ],
    );
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("unsupported Codex revision"),
        "stderr: {stderr}"
    );
    assert!(!missing_sock.exists());
}
