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
            "hc-ui-{prefix}-{}-{n}-{:x}",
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
    assert!(
        init["params"]["capabilities"]
            .get("requiredHumanApproval")
            .is_none()
    );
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

fn sample_user_input_request(req_id: i64, question_text: &str) -> Value {
    json!({
        "id": req_id,
        "method": "item/tool/requestUserInput",
        "params": {
            "threadId": "thr_wait_1",
            "turnId": "turn_1",
            "itemId": "call_1",
            "isBlocking": true,
            "questions": [{
                "id": "confirm_path",
                "header": "Confirm",
                "question": question_text,
                "isOther": false,
                "isSecret": false,
                "options": [
                    { "label": "Yes", "description": "Proceed" },
                    { "label": "No", "description": "Cancel" }
                ]
            }]
        }
    })
}

#[test]
fn pending_and_reply_enforce_exact_payload_and_never_implicitly_reject_unselected() {
    let dir = TempDir::new("ok");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    // 1. Observe pending: must send minimal thread/resume, ignore unrelated approval without
    //    sending -32601 rejection, return payload_sha256, and call thread/unsubscribe.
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
                        "id": "thr_wait_1",
                        "status": {
                            "type": "active",
                            "activeFlags": ["waitingOnUserInput"]
                        }
                    }
                }
            }),
        );

        let resume_req = read_json(&mut ws);
        assert_eq!(resume_req["method"], "thread/resume");
        // Strictly minimal: threadId ONLY (no policy overrides or persistence).
        assert_eq!(resume_req["params"], json!({ "threadId": "thr_wait_1" }));
        write_json(
            &mut ws,
            &json!({
                "id": resume_req["id"],
                "result": { "thread": { "id": "thr_wait_1" } }
            }),
        );

        // Replay an unrelated approval request AND the target requestUserInput.
        write_json(
            &mut ws,
            &json!({
                "id": 99,
                "method": "item/commandExecution/requestApproval",
                "params": { "threadId": "thr_wait_1", "turnId": "turn_1", "itemId": "cmd_1" }
            }),
        );
        write_json(
            &mut ws,
            &sample_user_input_request(42, "Proceed with plan?"),
        );

        // Next client message MUST be thread/unsubscribe (NO reply or -32601 rejection for 99 or 42).
        let unsub = read_json(&mut ws);
        assert_eq!(unsub["method"], "thread/unsubscribe");
        assert_eq!(unsub["params"], json!({ "threadId": "thr_wait_1" }));
        write_json(
            &mut ws,
            &json!({ "id": unsub["id"], "result": { "status": "unsubscribed" } }),
        );
        let _ = ws.close(None);
    });

    let pending_out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "user-input",
            "pending",
            "--socket",
            &sock_str,
            "--thread",
            "thr_wait_1",
            "--attach",
        ],
    );
    server1.join().expect("join server1");
    assert!(
        pending_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&pending_out.stderr)
    );
    let pending_body: Value = serde_json::from_slice(&pending_out.stdout).expect("parse pending");
    assert_eq!(pending_body["meta"]["outcome"], "observed");
    let reqs = pending_body["result"]["requests"].as_array().unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0]["request_id"], 42);
    let sha = reqs[0]["payload_sha256"].as_str().unwrap().to_owned();
    assert_eq!(sha.len(), 64);

    // 2. ID reuse guard: same request_id (42) with modified question text -> MUST reject without replying!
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
                        "id": "thr_wait_1",
                        "status": { "type": "active", "activeFlags": ["waitingOnUserInput"] }
                    }
                }
            }),
        );
        let resume_req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({ "id": resume_req["id"], "result": { "thread": { "id": "thr_wait_1" } } }),
        );
        write_json(
            &mut ws,
            &sample_user_input_request(42, "DIFFERENT QUESTION?"),
        );
        // Must go straight to thread/unsubscribe without answering id 42.
        let unsub = read_json(&mut ws);
        assert_eq!(unsub["method"], "thread/unsubscribe");
        write_json(
            &mut ws,
            &json!({ "id": unsub["id"], "result": { "status": "unsubscribed" } }),
        );
        let _ = ws.close(None);
    });

    let reuse_out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "user-input",
            "reply",
            "--socket",
            &sock_str,
            "--thread",
            "thr_wait_1",
            "--attach",
            "--request-id",
            "42",
            "--payload-sha256",
            &sha,
            "--answers-json",
            r#"{"confirm_path":{"choice":"Yes"}}"#,
        ],
    );
    server2.join().expect("join server2");
    assert!(!reuse_out.status.success());
    assert!(reuse_out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&reuse_out.stderr).contains("payload digest mismatch"));

    // 3. Exact ID + exact payload_sha256 -> sends exact reply, observes serverRequest/resolved, reports dispatched.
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
                        "id": "thr_wait_1",
                        "status": { "type": "active", "activeFlags": ["waitingOnUserInput"] }
                    }
                }
            }),
        );
        let resume_req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({ "id": resume_req["id"], "result": { "thread": { "id": "thr_wait_1" } } }),
        );
        write_json(
            &mut ws,
            &sample_user_input_request(42, "Proceed with plan?"),
        );

        let reply = read_json(&mut ws);
        assert_eq!(reply["id"], 42);
        assert_eq!(
            reply["result"],
            json!({
                "answers": {
                    "confirm_path": { "answers": ["Yes"] }
                }
            })
        );
        write_json(
            &mut ws,
            &json!({
                "method": "serverRequest/resolved",
                "params": { "threadId": "thr_wait_1", "requestId": 42 }
            }),
        );
        let unsub = read_json(&mut ws);
        assert_eq!(unsub["method"], "thread/unsubscribe");
        write_json(
            &mut ws,
            &json!({ "id": unsub["id"], "result": { "status": "unsubscribed" } }),
        );
        let _ = ws.close(None);
    });

    let reply_out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "--trace",
            "app-server",
            "user-input",
            "reply",
            "--socket",
            &sock_str,
            "--thread",
            "thr_wait_1",
            "--attach",
            "--request-id",
            "42",
            "--payload-sha256",
            &sha,
            "--answers-json",
            r#"{"confirm_path":{"choice":"Yes"}}"#,
        ],
    );
    server3.join().expect("join server3");
    assert!(
        reply_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&reply_out.stderr)
    );
    let reply_body: Value = serde_json::from_slice(&reply_out.stdout).expect("parse reply");
    assert_eq!(
        reply_body["meta"],
        json!({
            "harness": "codex",
            "namespace": "app-server", "binding": "protocol.tool.request_user_input",
            "outcome": "dispatched",
        })
    );
    assert_eq!(reply_body["result"]["request_id"], 42);
    assert_eq!(reply_body["result"]["payload_sha256"], sha);
    assert_eq!(reply_body["result"]["resolved"], true);
}

#[test]
fn guards_reject_missing_attach_and_non_waiting_threads_before_resume() {
    let dir = TempDir::new("guards");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let sock_str = sock.to_str().unwrap().to_owned();

    // Missing --attach fails locally before connecting.
    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_clone = Arc::clone(&accepted);
    let listener = UnixListener::bind(&sock).expect("bind listener");
    listener.set_nonblocking(true).unwrap();
    let watcher = thread::spawn(move || {
        for _ in 0..30 {
            if listener.accept().is_ok() {
                accepted_clone.store(true, Ordering::SeqCst);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    });
    let no_attach = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "user-input",
            "pending",
            "--socket",
            &sock_str,
            "--thread",
            "thr_1",
        ],
    );
    watcher.join().unwrap();
    assert!(!no_attach.status.success());
    assert!(no_attach.stdout.is_empty());
    assert!(!accepted.load(Ordering::SeqCst));

    // Non-waiting thread fails before thread/resume.
    let _ = fs::remove_file(&sock);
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
                        "ephemeral": false,
                        "id": "thr_1",
                        "status": { "type": "idle" }
                    }
                }
            }),
        );
        loop {
            match ws.read() {
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(Message::Ping(_) | Message::Pong(_)) => continue,
                Ok(Message::Text(t)) => panic!("must not call thread/resume on idle thread: {t}"),
                Ok(other) => panic!("unexpected frame: {other:?}"),
            }
        }
    });
    let idle_out = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "user-input",
            "pending",
            "--socket",
            &sock_str,
            "--thread",
            "thr_1",
            "--attach",
        ],
    );
    server.join().unwrap();
    assert!(!idle_out.status.success());
    assert!(idle_out.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&idle_out.stderr)
            .contains("not an already-loaded thread waiting on user input")
    );
}

#[test]
fn ambiguous_or_overflowed_replay_is_never_actionable() {
    for overflow in [false, true] {
        let dir = TempDir::new("ambiguous");
        write_fake_codex(dir.path(), "0.179.0");
        let sock = dir.path().join("daemon.sock");
        let server = spawn_mock_ws_server(&sock, move |mut ws| {
            handle_initialize(&mut ws);
            let read = read_json(&mut ws);
            write_json(
                &mut ws,
                &json!({"id":read["id"],"result":{"thread":{
                    "ephemeral": false,
                    "id":"thr_wait_1","status":{"type":"active","activeFlags":["waitingOnUserInput"]}
                }}}),
            );
            let resume = read_json(&mut ws);
            assert_eq!(resume["method"], "thread/resume");
            if overflow {
                for id in 1..=65 {
                    write_json(&mut ws, &sample_user_input_request(id, "Proceed?"));
                }
            } else {
                write_json(
                    &mut ws,
                    &json!({"id":resume["id"],"result":{"thread":{"id":"thr_wait_1"}}}),
                );
                write_json(&mut ws, &sample_user_input_request(42, "First request"));
                write_json(&mut ws, &sample_user_input_request(42, "Different request"));
            }
            if let Ok(Message::Text(msg)) = ws.read() {
                panic!("unexpected response to ambiguous replay: {msg}");
            }
        });
        let result = run_harnctl(
            dir.path(),
            &[
                "codex",
                "app-server",
                "user-input",
                "pending",
                "--socket",
                sock.to_str().unwrap(),
                "--thread",
                "thr_wait_1",
                "--attach",
            ],
        );
        server.join().unwrap();
        assert!(!result.status.success() && result.stdout.is_empty());
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains(if overflow {
                "buffer overflow"
            } else {
                "duplicate daemon request ID"
            }),
            "{error}"
        );
    }
}
