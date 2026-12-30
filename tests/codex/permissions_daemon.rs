use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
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
            "hc-perm-{prefix}-{}-{n}-{:x}",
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

fn handle_waiting_read_and_resume(
    ws: &mut WebSocket<UnixStream>,
    thread_id: &str,
    replayed: &[Value],
) {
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
                    "ephemeral": false,
                    "id": thread_id,
                    "status": {
                        "type": "active",
                        "activeFlags": ["waitingOnApproval"]
                    }
                }
            }
        }),
    );

    let resume_req = read_json(ws);
    assert_eq!(resume_req["method"], "thread/resume");
    assert_eq!(resume_req["params"], json!({ "threadId": thread_id }));
    write_json(
        ws,
        &json!({
            "id": resume_req["id"],
            "result": { "thread": { "id": thread_id } }
        }),
    );
    for msg in replayed {
        write_json(ws, msg);
    }
}

fn expect_unsubscribe(ws: &mut WebSocket<UnixStream>, thread_id: &str) {
    let unsub = read_json(ws);
    assert_eq!(unsub["method"], "thread/unsubscribe");
    assert_eq!(unsub["params"]["threadId"], thread_id);
    write_json(ws, &json!({ "id": unsub["id"], "result": {} }));
}

fn perm_request(id: Value, thread_id: &str, turn_id: &str, item_id: &str) -> Value {
    json!({
        "id": id,
        "method": "item/permissions/requestApproval",
        "params": {
            "threadId": thread_id,
            "turnId": turn_id,
            "itemId": item_id,
            "environmentId": null,
            "startedAtMs": 1_700_000_000_000_i64,
            "cwd": "/tmp/proj",
            "reason": "Write test file in project",
            "permissions": {
                "network": null,
                "fileSystem": {
                    "read": null,
                    "write": ["/tmp/proj"]
                }
            }
        }
    })
}

#[test]
fn permissions_reply_grants_exact_turn_scoped_request_and_confirms_resolution() {
    let tmp = TempDir::new("grant");
    write_fake_codex(tmp.path(), "0.179.0");
    let sock = tmp.path().join("daemon.sock");

    let handle = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        let req = perm_request(json!(11), "thr_perm_1", "turn_1", "call_perm_1");
        handle_waiting_read_and_resume(&mut ws, "thr_perm_1", &[req]);

        let reply = read_json(&mut ws);
        assert_eq!(reply["id"], 11);
        assert!(reply.get("method").is_none());
        assert_eq!(
            reply["result"],
            json!({
                "permissions": {
                    "fileSystem": {
                        "read": null,
                        "write": ["/tmp/proj"]
                    }
                },
                "scope": "turn"
            })
        );
        write_json(
            &mut ws,
            &json!({
                "method": "serverRequest/resolved",
                "params": { "threadId": "thr_perm_1", "requestId": 11 }
            }),
        );
        expect_unsubscribe(&mut ws, "thr_perm_1");
    });

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "approval",
            "permissions",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr_perm_1",
            "--attach",
            "--request-id",
            "11",
            "--turn",
            "turn_1",
            "--item",
            "call_perm_1",
            "--decision",
            "grant",
        ],
    );
    handle.join().expect("mock server thread");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse json");
    assert_eq!(
        body["meta"],
        json!({
            "harness": "codex",
            "namespace": "app-server", "binding": "protocol.approval.permissions",
            "outcome": "dispatched"
        })
    );
    assert_eq!(body["result"]["thread_id"], "thr_perm_1");
    assert_eq!(body["result"]["turn_id"], "turn_1");
    assert_eq!(body["result"]["item_id"], "call_perm_1");
    assert_eq!(body["result"]["request_id"], 11);
    assert_eq!(body["result"]["decision"], "grant");
    assert_eq!(body["result"]["scope"], "turn");
    assert_eq!(body["result"]["resolved"], true);
    assert_eq!(
        body["result"]["granted_permissions"],
        json!({ "fileSystem": { "read": null, "write": ["/tmp/proj"] } })
    );
}

#[test]
fn permissions_decline_preserves_string_request_id_and_sends_empty_turn_grant() {
    let tmp = TempDir::new("decline");
    write_fake_codex(tmp.path(), "0.179.0");
    let sock = tmp.path().join("daemon.sock");

    let handle = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        let req = perm_request(json!("42"), "thr_perm_2", "turn_2", "call_perm_2");
        handle_waiting_read_and_resume(&mut ws, "thr_perm_2", &[req]);

        let reply = read_json(&mut ws);
        assert_eq!(reply["id"], json!("42"));
        assert_eq!(
            reply["result"],
            json!({
                "permissions": {},
                "scope": "turn"
            })
        );
        write_json(
            &mut ws,
            &json!({
                "method": "serverRequest/resolved",
                "params": { "threadId": "thr_perm_2", "requestId": "42" }
            }),
        );
        expect_unsubscribe(&mut ws, "thr_perm_2");
    });

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "approval",
            "permissions",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr_perm_2",
            "--attach",
            "--request-id",
            r#""42""#,
            "--turn",
            "turn_2",
            "--item",
            "call_perm_2",
            "--decision",
            "decline",
        ],
    );
    handle.join().expect("mock server thread");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse json");
    assert_eq!(body["result"]["request_id"], json!("42"));
    assert_eq!(body["result"]["decision"], "decline");
    assert_eq!(body["result"]["scope"], "turn");
    assert_eq!(body["result"]["granted_permissions"], json!({}));
    assert_eq!(body["result"]["resolved"], true);
}

#[test]
fn permissions_reply_fails_closed_on_identity_or_digest_mismatch_without_answering() {
    let tmp = TempDir::new("mismatch");
    write_fake_codex(tmp.path(), "0.179.0");
    let sock = tmp.path().join("daemon.sock");

    let handle = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        let req = perm_request(json!(15), "thr_perm_3", "turn_actual", "call_actual");
        handle_waiting_read_and_resume(&mut ws, "thr_perm_3", &[req]);
        // Must NOT send any JSON-RPC reply; must go straight to thread/unsubscribe.
        expect_unsubscribe(&mut ws, "thr_perm_3");
    });

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "approval",
            "permissions",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr_perm_3",
            "--attach",
            "--request-id",
            "15",
            "--turn",
            "turn_wrong",
            "--item",
            "call_actual",
            "--decision",
            "grant",
        ],
    );
    handle.join().expect("mock server thread");
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("turnId"), "stderr: {stderr}");
}

#[test]
fn permissions_reply_ignores_non_permissions_server_requests_without_answering() {
    let tmp = TempDir::new("nonperm");
    write_fake_codex(tmp.path(), "0.179.0");
    let sock = tmp.path().join("daemon.sock");

    let handle = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        let cmd_req = json!({
            "id": 99,
            "method": "item/commandExecution/requestApproval",
            "params": {
                "kind": "commandExecution",
                "threadId": "thr_perm_4",
                "turnId": "turn_4",
                "itemId": "call_4",
                "startedAtMs": 1_700_000_000_000_i64,
                "command": "echo hi",
                "cwd": "/tmp/proj"
            }
        });
        handle_waiting_read_and_resume(&mut ws, "thr_perm_4", &[cmd_req]);
        // Must NOT answer or reject the command approval; must unsubscribe cleanly.
        expect_unsubscribe(&mut ws, "thr_perm_4");
    });

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "approval",
            "permissions",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr_perm_4",
            "--attach",
            "--request-id",
            "99",
            "--turn",
            "turn_4",
            "--item",
            "call_4",
            "--decision",
            "grant",
        ],
    );
    handle.join().expect("mock server thread");
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no pending permissions approval request"),
        "stderr: {stderr}"
    );
}
