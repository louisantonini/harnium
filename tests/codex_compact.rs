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
            "hc-cp-{prefix}-{}-{n}-{:x}",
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
fn compact_start_guards_idle_thread_and_distinguishes_dispatch_from_completion() {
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

        let compact_req = read_json(&mut ws);
        assert_eq!(compact_req["method"], "thread/compact/start");
        assert_eq!(
            compact_req["params"],
            json!({
                "threadId": "thr_idle_1",
            })
        );
        write_json(
            &mut ws,
            &json!({
                "id": compact_req["id"],
                "result": {}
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
            "session",
            "compact",
            "--socket",
            &sock_str,
            "--thread",
            "thr_idle_1",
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
            "capability": "session.thread.compact.start",
            "implementation": "daemon",
            "outcome": "dispatched",
        })
    );
    assert_eq!(body["result"]["thread_id"], "thr_idle_1");
    assert_eq!(body["result"]["status"], "dispatched");
    assert_eq!(body["result"]["completed"], false);
    assert_eq!(body["result"]["daemon"]["version"], "0.179.0");
    assert_eq!(
        PathBuf::from(body["result"]["daemon"]["socket"].as_str().unwrap()),
        fs::canonicalize(&sock).expect("canonicalize sock")
    );

    let trace: Value =
        serde_json::from_slice(&out.stderr).expect("trace receipt written to stderr");
    assert_eq!(trace, body["meta"]);
}

#[test]
fn compact_start_rejects_active_thread_without_calling_compact() {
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
            "session",
            "compact",
            "--socket",
            &sock_str,
            "--thread",
            "thr_busy_1",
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
fn compact_start_rejects_not_loaded_and_system_error_threads_without_mutating() {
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
                "session",
                "compact",
                "--socket",
                &sock_str,
                "--thread",
                "thr_1",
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
fn compact_start_rejects_mismatched_thread_id_and_non_empty_compact_response() {
    // 1. Mismatched thread.id in thread/read fails before thread/compact/start.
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
                "session",
                "compact",
                "--socket",
                &sock_str,
                "--thread",
                "thr_expected",
            ],
        );
        server.join().expect("join mock server");

        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("mismatched thread ID"), "stderr: {stderr}");
    }

    // 2. Non-empty thread/compact/start response fails closed.
    {
        let dir = TempDir::new("badresp");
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
            let compact_req = read_json(&mut ws);
            assert_eq!(compact_req["method"], "thread/compact/start");
            write_json(
                &mut ws,
                &json!({
                    "id": compact_req["id"],
                    "result": {
                        "unexpected": "field"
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
                "session",
                "compact",
                "--socket",
                &sock_str,
                "--thread",
                "thr_1",
            ],
        );
        server.join().expect("join mock server");

        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("expected empty object"),
            "stderr: {stderr}"
        );
    }
}

#[test]
fn compact_start_validates_locally_and_gates_version_before_connecting() {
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
        vec!["codex", "app-server", "session", "compact", "--socket", &sock_str, "--thread", ""],
        vec!["codex", "app-server", "session", "compact", "--socket", &sock_str, "--thread", " bad"],
        vec!["codex", "app-server", "session", "compact", "--socket", "", "--thread", "thr_1"],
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
            "session",
            "compact",
            "--socket",
            missing_sock.to_str().unwrap(),
            "--thread",
            "thr_1",
        ],
    );
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("binding unavailable") || stderr.contains("operation unavailable") || stderr.contains("unsupported Codex revision"),
        "stderr: {stderr}"
    );
    assert!(!missing_sock.exists());
}
