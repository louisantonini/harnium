use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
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
            "hc-td-{prefix}-{}-{n}-{:x}",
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
fn turn_steer_sends_exact_wire_payload_and_returns_dispatched_outcome() {
    let dir = TempDir::new("steer-ok");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        let req = read_json(&mut ws);
        assert_eq!(req["method"], "turn/steer");
        assert_eq!(
            req["params"],
            json!({
                "threadId": "thr_alpha",
                "expectedTurnId": "turn_42",
                "input": [{
                    "type": "text",
                    "text": "focus on unit tests",
                    "text_elements": [],
                }],
                "clientUserMessageId": "msg_9",
            })
        );
        write_json(&mut ws, &json!({"id": req["id"], "result": {"turnId": "turn_42"}}));
        let _ = ws.close(None);
    });

    let out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "turn",
            "steer",
            "--socket",
            &sock_str,
            "--thread",
            "thr_alpha",
            "--turn",
            "turn_42",
            "--client-message-id",
            "msg_9",
            "focus on unit tests",
        ],
    );
    server.join().expect("server thread");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse stdout json");
    assert_eq!(
        payload["meta"],
        json!({
            "harness": "codex",
            "namespace": "app-server", "binding": "protocol.turn.steer",
            "outcome": "dispatched",
        })
    );
    assert_eq!(payload["result"]["thread_id"], "thr_alpha");
    assert_eq!(payload["result"]["turn_id"], "turn_42");
    assert_eq!(payload["result"]["daemon"]["version"], "0.179.0");
    assert_eq!(payload["result"]["daemon"]["codex_home"], "/tmp/mock-codex-home");

    let trace: Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stderr).trim()).expect("parse trace");
    assert_eq!(trace, payload["meta"]);
}

#[test]
fn turn_steer_rejects_mismatched_turn_id_and_rpc_errors() {
    let dir = TempDir::new("steer-err");
    write_fake_codex(dir.path(), "0.179.0");

    // 1. Mismatched turnId in response fails closed.
    let sock1 = dir.path().join("mismatch.sock");
    let server1 = spawn_mock_ws_server(&sock1, |mut ws| {
        handle_initialize(&mut ws);
        let req = read_json(&mut ws);
        assert_eq!(req["method"], "turn/steer");
        write_json(&mut ws, &json!({"id": req["id"], "result": {"turnId": "turn_other"}}));
        let _ = ws.close(None);
    });
    let out1 = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "turn",
            "steer",
            "--socket",
            sock1.to_str().unwrap(),
            "--thread",
            "thr_1",
            "--turn",
            "turn_expected",
            "steer text",
        ],
    );
    server1.join().expect("server1");
    assert!(!out1.status.success());
    assert!(out1.stdout.is_empty());
    let stderr1 = String::from_utf8_lossy(&out1.stderr);
    assert!(stderr1.contains("unexpected turn id `turn_other`"), "{stderr1}");
    assert!(stderr1.contains(r#""outcome":"unknown""#), "{stderr1}");

    // 2. Stale / mismatched RPC error from daemon propagates cleanly.
    let sock2 = dir.path().join("rpcerr.sock");
    let server2 = spawn_mock_ws_server(&sock2, |mut ws| {
        handle_initialize(&mut ws);
        let req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": req["id"],
                "error": {
                    "code": -32600,
                    "message": "expected active turn id `turn_stale` but found `turn_live`"
                }
            }),
        );
        let _ = ws.close(None);
    });
    let out2 = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "steer",
            "--socket",
            sock2.to_str().unwrap(),
            "--thread",
            "thr_1",
            "--turn",
            "turn_stale",
            "steer text",
        ],
    );
    server2.join().expect("server2");
    assert!(!out2.status.success());
    assert!(out2.stdout.is_empty());
    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    assert!(stderr2.contains("expected active turn id"), "{stderr2}");
}

fn handle_interrupt_preflight(ws: &mut WebSocket<UnixStream>) {
    handle_initialize(ws);
    let read = read_json(ws);
    assert_eq!(read["method"], "thread/read");
    assert_eq!(read["params"]["includeTurns"], false);
    write_json(ws, &json!({
        "id": read["id"],
        "result": {"thread": {"id": read["params"]["threadId"], "ephemeral": false}},
    }));
}

#[test]
fn turn_interrupt_validates_empty_object_and_extracts_buffered_terminal_status() {
    let dir = TempDir::new("int-ok");
    write_fake_codex(dir.path(), "0.179.0");

    // 1. With buffered turn/completed notification before response.
    let sock1 = dir.path().join("with-notif.sock");
    let server1 = spawn_mock_ws_server(&sock1, |mut ws| {
        handle_interrupt_preflight(&mut ws);
        let req = read_json(&mut ws);
        assert_eq!(req["method"], "turn/interrupt");
        assert_eq!(
            req["params"],
            json!({
                "threadId": "thr_beta",
                "turnId": "turn_7",
            })
        );
        write_json(
            &mut ws,
            &json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr_beta",
                    "turn": {"id": "turn_7", "status": "interrupted"},
                }
            }),
        );
        write_json(&mut ws, &json!({"id": req["id"], "result": {}}));
        let _ = ws.close(None);
    });
    let out1 = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "turn",
            "interrupt",
            "--socket",
            sock1.to_str().unwrap(),
            "--thread",
            "thr_beta",
            "--turn",
            "turn_7",
        ],
    );
    server1.join().expect("server1");
    assert!(out1.status.success(), "stderr: {}", String::from_utf8_lossy(&out1.stderr));
    let payload1: Value = serde_json::from_slice(&out1.stdout).expect("parse stdout1");
    assert_eq!(
        payload1["meta"],
        json!({
            "harness": "codex",
            "namespace": "app-server", "binding": "protocol.turn.interrupt",
            "outcome": "confirmed",
        })
    );
    assert_eq!(payload1["result"]["thread_id"], "thr_beta");
    assert_eq!(payload1["result"]["turn_id"], "turn_7");
    assert_eq!(payload1["result"]["terminal_status"], "interrupted");

    // 2. Without notification (unsubscribed daemon client), confirms exact turn via thread/read readback.
    let sock2 = dir.path().join("readback-ok.sock");
    let server2 = spawn_mock_ws_server(&sock2, |mut ws| {
        handle_interrupt_preflight(&mut ws);
        let req = read_json(&mut ws);
        assert_eq!(req["method"], "turn/interrupt");
        write_json(&mut ws, &json!({"id": req["id"], "result": {}}));
        // First readback sees inProgress, second sees interrupted for exact turn_8.
        let read1 = read_json(&mut ws);
        assert_eq!(read1["method"], "thread/read");
        assert_eq!(
            read1["params"],
            json!({"threadId": "thr_beta", "includeTurns": true})
        );
        write_json(
            &mut ws,
            &json!({
                "id": read1["id"],
                "result": {
                    "thread": {
                        "id": "thr_beta",
                        "turns": [
                            {"id": "turn_7", "status": "completed"},
                            {"id": "turn_8", "status": "inProgress"},
                        ]
                    }
                }
            }),
        );
        let read2 = read_json(&mut ws);
        assert_eq!(read2["method"], "thread/read");
        write_json(
            &mut ws,
            &json!({
                "id": read2["id"],
                "result": {
                    "thread": {
                        "id": "thr_beta",
                        "turns": [
                            {"id": "turn_7", "status": "completed"},
                            {"id": "turn_8", "status": "interrupted"},
                        ]
                    }
                }
            }),
        );
        let _ = ws.close(None);
    });
    let out2 = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "turn",
            "interrupt",
            "--socket",
            sock2.to_str().unwrap(),
            "--thread",
            "thr_beta",
            "--turn",
            "turn_8",
        ],
    );
    server2.join().expect("server2");
    assert!(out2.status.success(), "stderr: {}", String::from_utf8_lossy(&out2.stderr));
    let payload2: Value = serde_json::from_slice(&out2.stdout).expect("parse stdout2");
    assert_eq!(payload2["meta"]["outcome"], "confirmed");
    assert_eq!(payload2["result"]["terminal_status"], "interrupted");

    // 3. Non-empty result object is rejected.
    let sock3 = dir.path().join("bad-res.sock");
    let server3 = spawn_mock_ws_server(&sock3, |mut ws| {
        handle_interrupt_preflight(&mut ws);
        let req = read_json(&mut ws);
        write_json(&mut ws, &json!({"id": req["id"], "result": {"unexpected": true}}));
        let _ = ws.close(None);
    });
    let out3 = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "turn",
            "interrupt",
            "--socket",
            sock3.to_str().unwrap(),
            "--thread",
            "thr_beta",
            "--turn",
            "turn_9",
        ],
    );
    server3.join().expect("server3");
    assert!(!out3.status.success());
    assert!(out3.stdout.is_empty());
}

#[test]
fn turn_interrupt_reports_unknown_when_interruption_is_not_confirmed_for_exact_turn() {
    let dir = TempDir::new("int-unconfirmed");
    write_fake_codex(dir.path(), "0.179.0");

    // 1. Buffered turn/completed with status "completed" (raced with normal completion) -> unknown.
    let sock1 = dir.path().join("notif-completed.sock");
    let server1 = spawn_mock_ws_server(&sock1, |mut ws| {
        handle_interrupt_preflight(&mut ws);
        let req = read_json(&mut ws);
        assert_eq!(req["method"], "turn/interrupt");
        write_json(
            &mut ws,
            &json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr_race",
                    "turn": {"id": "turn_1", "status": "completed"},
                }
            }),
        );
        write_json(&mut ws, &json!({"id": req["id"], "result": {}}));
        let _ = ws.close(None);
    });
    let out1 = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "turn",
            "interrupt",
            "--socket",
            sock1.to_str().unwrap(),
            "--thread",
            "thr_race",
            "--turn",
            "turn_1",
        ],
    );
    server1.join().expect("server1");
    assert!(!out1.status.success());
    assert!(out1.stdout.is_empty());
    let stderr1 = String::from_utf8_lossy(&out1.stderr);
    assert!(stderr1.contains("interrupt not confirmed"), "{stderr1}");
    assert!(stderr1.contains("completed"), "{stderr1}");
    assert!(stderr1.contains(r#""outcome":"unknown""#), "{stderr1}");

    // 2. Readback shows a different turn interrupted while target turn_2 completed -> unknown.
    let sock2 = dir.path().join("readback-completed.sock");
    let server2 = spawn_mock_ws_server(&sock2, |mut ws| {
        handle_interrupt_preflight(&mut ws);
        let req = read_json(&mut ws);
        assert_eq!(req["method"], "turn/interrupt");
        write_json(&mut ws, &json!({"id": req["id"], "result": {}}));
        let read = read_json(&mut ws);
        assert_eq!(read["method"], "thread/read");
        write_json(
            &mut ws,
            &json!({
                "id": read["id"],
                "result": {
                    "thread": {
                        "id": "thr_race",
                        "turns": [
                            {"id": "turn_1", "status": "interrupted"},
                            {"id": "turn_2", "status": "completed"},
                        ]
                    }
                }
            }),
        );
        let _ = ws.close(None);
    });
    let out2 = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "turn",
            "interrupt",
            "--socket",
            sock2.to_str().unwrap(),
            "--thread",
            "thr_race",
            "--turn",
            "turn_2",
        ],
    );
    server2.join().expect("server2");
    assert!(!out2.status.success());
    assert!(out2.stdout.is_empty());
    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    assert!(stderr2.contains("interrupt not confirmed"), "{stderr2}");
    assert!(stderr2.contains("completed"), "{stderr2}");
    assert!(stderr2.contains(r#""outcome":"unknown""#), "{stderr2}");

    // 3. Readback fails (e.g. ephemeral thread without includeTurns) -> unknown.
    let sock3 = dir.path().join("readback-err.sock");
    let server3 = spawn_mock_ws_server(&sock3, |mut ws| {
        handle_interrupt_preflight(&mut ws);
        let req = read_json(&mut ws);
        assert_eq!(req["method"], "turn/interrupt");
        write_json(&mut ws, &json!({"id": req["id"], "result": {}}));
        let read = read_json(&mut ws);
        assert_eq!(read["method"], "thread/read");
        write_json(
            &mut ws,
            &json!({
                "id": read["id"],
                "error": {
                    "code": -32600,
                    "message": "ephemeral threads do not support includeTurns"
                }
            }),
        );
        let _ = ws.close(None);
    });
    let out3 = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "turn",
            "interrupt",
            "--socket",
            sock3.to_str().unwrap(),
            "--thread",
            "thr_ephemeral",
            "--turn",
            "turn_3",
        ],
    );
    server3.join().expect("server3");
    assert!(!out3.status.success());
    assert!(out3.stdout.is_empty());
    let stderr3 = String::from_utf8_lossy(&out3.stderr);
    assert!(stderr3.contains("ephemeral threads do not support includeTurns"), "{stderr3}");
    assert!(stderr3.contains(r#""outcome":"unknown""#), "{stderr3}");

    // 4. Readback returns mismatched thread.id -> unknown.
    let sock4 = dir.path().join("readback-wrong-thread.sock");
    let server4 = spawn_mock_ws_server(&sock4, |mut ws| {
        handle_interrupt_preflight(&mut ws);
        let req = read_json(&mut ws);
        write_json(&mut ws, &json!({"id": req["id"], "result": {}}));
        let read = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": read["id"],
                "result": {
                    "thread": {
                        "id": "thr_other",
                        "turns": [{"id": "turn_4", "status": "interrupted"}]
                    }
                }
            }),
        );
        let _ = ws.close(None);
    });
    let out4 = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "turn",
            "interrupt",
            "--socket",
            sock4.to_str().unwrap(),
            "--thread",
            "thr_expected",
            "--turn",
            "turn_4",
        ],
    );
    server4.join().expect("server4");
    assert!(!out4.status.success());
    assert!(out4.stdout.is_empty());
    let stderr4 = String::from_utf8_lossy(&out4.stderr);
    assert!(stderr4.contains("unexpected thread id `thr_other`"), "{stderr4}");
    assert!(stderr4.contains(r#""outcome":"unknown""#), "{stderr4}");
}

#[test]
fn invalid_turn_arguments_fail_before_connecting_to_daemon() {
    let dir = TempDir::new("precheck");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&sock).expect("bind listener");
    fs::set_permissions(&sock, fs::Permissions::from_mode(0o600)).expect("chmod 0600");
    listener.set_nonblocking(true).expect("nonblocking");
    let connected = Arc::new(AtomicBool::new(false));
    let sock_str = sock.to_str().unwrap();

    for bad in [
        vec!["codex", "app-server", "turn", "steer", "--socket", sock_str, "--thread", "", "--turn", "t1", "hi"],
        vec!["codex", "app-server", "turn", "steer", "--socket", sock_str, "--thread", "th1", "--turn", "", "hi"],
        vec!["codex", "app-server", "turn", "steer", "--socket", sock_str, "--thread", "th1", "--turn", "t1", "   "],
        vec!["codex", "app-server", "turn", "interrupt", "--socket", sock_str, "--thread", "", "--turn", "t1"],
        vec!["codex", "app-server", "turn", "interrupt", "--socket", sock_str, "--thread", "th1", "--turn", ""],
    ] {
        let out = run_harnctl(dir.path(), &bad);
        assert!(!out.status.success(), "{bad:?}");
        assert!(out.stdout.is_empty(), "{bad:?}");
        if listener.accept().is_ok() {
            connected.store(true, Ordering::SeqCst);
        }
    }
    assert!(
        !connected.load(Ordering::SeqCst),
        "invalid arguments must fail before connecting to daemon socket"
    );
}
