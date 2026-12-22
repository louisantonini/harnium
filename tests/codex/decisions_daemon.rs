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
            "hc-dec-{prefix}-{}-{n}-{:x}",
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
    assert!(init["params"]["capabilities"].get("requiredHumanApproval").is_none());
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

fn cmd_approval(id: i64, kind: &str, cmd: &str) -> Value {
    json!({
        "id": id,
        "method": "item/commandExecution/requestApproval",
        "params": {
            "kind": kind,
            "threadId": "thr_app_1",
            "turnId": "turn_1",
            "itemId": format!("item_{id}"),
            "startedAtMs": 1700000000000_i64,
            "command": cmd,
            "cwd": "/tmp/proj",
            "availableDecisions": ["accept", "acceptForSession", "decline", "cancel"]
        }
    })
}

fn file_approval(id: i64, reason: &str) -> Value {
    json!({
        "id": id,
        "method": "item/fileChange/requestApproval",
        "params": {
            "threadId": "thr_app_1",
            "turnId": "turn_1",
            "itemId": format!("item_{id}"),
            "startedAtMs": 1700000000001_i64,
            "reason": reason
        }
    })
}

#[test]
fn approval_pending_filters_human_and_verification_and_decides_exact_once_only() {
    let dir = TempDir::new("ok");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    // 1. Observe pending: must ignore humanCommand + elicitation without rejecting them,
    //    and return only ordinary command_execution + file_change.
    let server1 = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        let read_req = read_json(&mut ws);
        assert_eq!(read_req["method"], "thread/read");
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "ephemeral": false,
                        "id": "thr_app_1",
                        "status": { "type": "active", "activeFlags": ["waitingOnApproval"] }
                    }
                }
            }),
        );
        let resume_req = read_json(&mut ws);
        assert_eq!(resume_req["method"], "thread/resume");
        assert_eq!(resume_req["params"], json!({ "threadId": "thr_app_1" }));
        write_json(
            &mut ws,
            &json!({ "id": resume_req["id"], "result": { "thread": { "id": "thr_app_1" } } }),
        );

        write_json(&mut ws, &cmd_approval(10, "humanCommand", "sudo rm"));
        write_json(
            &mut ws,
            &json!({
                "id": 11,
                "method": "mcpServer/elicitation/request",
                "params": { "threadId": "thr_app_1" }
            }),
        );
        write_json(&mut ws, &cmd_approval(12, "command", "echo ok"));
        write_json(&mut ws, &file_approval(13, "write hello.txt"));

        // Must NOT send any reply or -32601 rejection for 10, 11, 12, or 13.
        let unsub = read_json(&mut ws);
        assert_eq!(unsub["method"], "thread/unsubscribe");
        write_json(&mut ws, &json!({ "id": unsub["id"], "result": { "status": "unsubscribed" } }));
        let _ = ws.close(None);
    });

    let pending_out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "approval",
            "pending",
            "--socket",
            &sock_str,
            "--thread",
            "thr_app_1",
            "--attach",
        ],
    );
    server1.join().unwrap();
    assert!(
        pending_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&pending_out.stderr)
    );
    let pending_body: Value = serde_json::from_slice(&pending_out.stdout).unwrap();
    assert_eq!(pending_body["meta"]["outcome"], "observed");
    let reqs = pending_body["result"]["requests"].as_array().unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0]["request_id"], 12);
    assert_eq!(reqs[0]["kind"], "command_execution");
    assert_eq!(reqs[1]["request_id"], 13);
    assert_eq!(reqs[1]["kind"], "file_change");
    let cmd_sha = reqs[0]["payload_sha256"].as_str().unwrap().to_owned();
    let file_sha = reqs[1]["payload_sha256"].as_str().unwrap().to_owned();

    // 2. Kind mismatch + payload digest mismatch fail closed without replying.
    let _ = fs::remove_file(&sock);
    let server2 = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        let read_req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "ephemeral": false,
                        "id": "thr_app_1",
                        "status": { "type": "active", "activeFlags": ["waitingOnApproval"] }
                    }
                }
            }),
        );
        let resume_req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({ "id": resume_req["id"], "result": { "thread": { "id": "thr_app_1" } } }),
        );
        write_json(&mut ws, &cmd_approval(12, "command", "echo DIFFERENT"));
        let unsub = read_json(&mut ws);
        assert_eq!(unsub["method"], "thread/unsubscribe");
        write_json(&mut ws, &json!({ "id": unsub["id"], "result": { "status": "unsubscribed" } }));
        let _ = ws.close(None);
    });
    let mismatch_out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "approval",
            "command",
            "--socket",
            &sock_str,
            "--thread",
            "thr_app_1",
            "--attach",
            "--request-id",
            "12",
            "--payload-sha256",
            &cmd_sha,
            "--decision",
            "accept",
        ],
    );
    server2.join().unwrap();
    assert!(!mismatch_out.status.success());
    assert!(mismatch_out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&mismatch_out.stderr).contains("payload digest mismatch"));

    // 3. Exact once-only file-change decline succeeds with dispatched outcome.
    let _ = fs::remove_file(&sock);
    let server3 = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        let read_req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "ephemeral": false,
                        "id": "thr_app_1",
                        "status": { "type": "active", "activeFlags": ["waitingOnApproval"] }
                    }
                }
            }),
        );
        let resume_req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({ "id": resume_req["id"], "result": { "thread": { "id": "thr_app_1" } } }),
        );
        write_json(&mut ws, &file_approval(13, "write hello.txt"));
        let reply = read_json(&mut ws);
        assert_eq!(reply["id"], 13);
        assert_eq!(reply["result"], json!({ "decision": "decline" }));
        write_json(
            &mut ws,
            &json!({
                "method": "serverRequest/resolved",
                "params": { "threadId": "thr_app_1", "requestId": 13 }
            }),
        );
        let unsub = read_json(&mut ws);
        assert_eq!(unsub["method"], "thread/unsubscribe");
        write_json(&mut ws, &json!({ "id": unsub["id"], "result": { "status": "unsubscribed" } }));
        let _ = ws.close(None);
    });
    let file_out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "approval",
            "file-change",
            "--socket",
            &sock_str,
            "--thread",
            "thr_app_1",
            "--attach",
            "--request-id",
            "13",
            "--payload-sha256",
            &file_sha,
            "--decision",
            "decline",
        ],
    );
    server3.join().unwrap();
    assert!(
        file_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&file_out.stderr)
    );
    let file_body: Value = serde_json::from_slice(&file_out.stdout).unwrap();
    assert_eq!(
        file_body["meta"],
        json!({
            "harness": "codex",
            "namespace": "app-server", "binding": "protocol.approval.file_change",
            "outcome": "dispatched",
        })
    );
    assert_eq!(file_body["result"]["decision"], "decline");
    assert_eq!(file_body["result"]["resolved"], true);
}
