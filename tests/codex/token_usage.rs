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
            "hc-tu-{prefix}-{}-{n}-{:x}",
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
    assert_eq!(params.get("excludeTurns").and_then(Value::as_bool), Some(true));
    assert_eq!(
        params.len(),
        2,
        "thread/resume must not pass config overrides"
    );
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

fn token_usage_notification(
    thread_id: &str,
    turn_id: &str,
    total_tokens: i64,
    last_tokens: i64,
    context_window: Option<i64>,
) -> Value {
    json!({
        "method": "thread/tokenUsage/updated",
        "params": {
            "threadId": thread_id,
            "turnId": turn_id,
            "tokenUsage": {
                "total": {
                    "totalTokens": total_tokens,
                    "inputTokens": total_tokens - 10,
                    "cachedInputTokens": 5,
                    "cacheWriteInputTokens": 2,
                    "outputTokens": 10,
                    "reasoningOutputTokens": 3
                },
                "last": {
                    "totalTokens": last_tokens,
                    "inputTokens": last_tokens - 4,
                    "cachedInputTokens": 1,
                    "outputTokens": 4,
                    "reasoningOutputTokens": 1
                },
                "modelContextWindow": context_window
            }
        }
    })
}

#[test]
fn codex_session_token_usage_filters_and_stops_on_turn_end() {
    let tmp = TempDir::new("filter");
    write_fake_codex(tmp.path(), "0.179.0");
    let sock = tmp.path().join("daemon.sock");

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-target");

        // 1. Non-thread notification -> dropped_non_thread_count
        write_json(
            &mut ws,
            &json!({
                "method": "account/rateLimits/updated",
                "params": { "rateLimits": {} }
            }),
        );
        // 2. Other thread token usage -> dropped_other_thread_count
        write_json(
            &mut ws,
            &token_usage_notification("thr-other", "turn-1", 999, 999, Some(128000)),
        );
        // 3. Target thread, other method -> dropped_other_method_count
        write_json(
            &mut ws,
            &json!({
                "method": "item/agentMessage/delta",
                "params": { "threadId": "thr-target", "turnId": "turn-1", "delta": "hi" }
            }),
        );
        // 4. Target thread, other turn -> dropped_other_turn_count
        write_json(
            &mut ws,
            &token_usage_notification("thr-target", "turn-other", 50, 50, Some(200000)),
        );
        // 5. Target thread + target turn (update #1)
        write_json(
            &mut ws,
            &token_usage_notification("thr-target", "turn-1", 100, 100, Some(200000)),
        );
        // 6. Target thread + target turn (update #2)
        write_json(
            &mut ws,
            &token_usage_notification("thr-target", "turn-1", 180, 80, Some(200000)),
        );
        // 7. turn/completed for other turn -> dropped_other_method_count, does NOT stop
        write_json(
            &mut ws,
            &json!({
                "method": "turn/completed",
                "params": { "threadId": "thr-target", "turn": { "id": "turn-other", "status": "completed" } }
            }),
        );
        // 8. turn/completed for target turn -> dropped_other_method_count, stops window
        write_json(
            &mut ws,
            &json!({
                "method": "turn/completed",
                "params": { "threadId": "thr-target", "turn": { "id": "turn-1", "status": "completed" } }
            }),
        );

        handle_unsubscribe(&mut ws, "thr-target");
    });

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "session",
            "token-usage",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr-target",
            "--turn",
            "turn-1",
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

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse stdout");
    assert_eq!(
        payload["meta"],
        json!({
            "harness": "codex",
            "namespace": "app-server", "binding": "session.event.thread.token_usage.updated",
            "implementation": "daemon",
            "outcome": "observed"
        })
    );
    let res = &payload["result"];
    assert_eq!(res["thread_id"], "thr-target");
    assert_eq!(res["turn_filter"], "turn-1");
    assert_eq!(res["until_turn_end"], true);
    assert_eq!(res["stop_reason"], "turn_completed");
    assert_eq!(res["truncated"], false);
    assert_eq!(res["observed_count"], 2);
    assert_eq!(res["dropped_non_thread_count"], 1);
    assert_eq!(res["dropped_other_thread_count"], 1);
    assert_eq!(res["dropped_other_method_count"], 2);
    assert_eq!(res["dropped_other_turn_count"], 2);
    assert_eq!(res["subscription"]["unsubscribed"], true);

    let updates = res["updates"].as_array().expect("updates array");
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0]["seq"], 1);
    assert_eq!(updates[0]["method"], "thread/tokenUsage/updated");
    assert_eq!(updates[0]["total"]["total_tokens"], 100);
    assert_eq!(updates[0]["total"]["cache_write_input_tokens"], 2);
    assert!(updates[0]["last"]["cache_write_input_tokens"].is_null());
    assert_eq!(updates[0]["model_context_window"], 200000);
    assert_eq!(
        updates[0]["params"],
        token_usage_notification("thr-target", "turn-1", 100, 100, Some(200000))["params"]
    );

    assert_eq!(updates[1]["seq"], 2);
    assert_eq!(updates[1]["total"]["total_tokens"], 180);
    assert_eq!(updates[1]["last"]["total_tokens"], 80);
    assert_eq!(res["latest"], updates[1]);
}

#[test]
fn codex_session_token_usage_distinguishes_absent_zero_null_and_preserves_extra_fields() {
    let tmp = TempDir::new("fidelity");
    write_fake_codex(tmp.path(), "0.179.0");
    let sock = tmp.path().join("daemon.sock");

    let params_absent_ctx = json!({
        "threadId": "thr-fid",
        "turnId": "turn-1",
        "extraNotificationField": "kept",
        "tokenUsage": {
            "total": {
                "totalTokens": 10,
                "inputTokens": 6,
                "cachedInputTokens": 0,
                "cacheWriteInputTokens": 0,
                "outputTokens": 4,
                "reasoningOutputTokens": 0,
                "extraTotal": 1
            },
            "last": {
                "totalTokens": 10,
                "inputTokens": 6,
                "cachedInputTokens": 0,
                "outputTokens": 4,
                "reasoningOutputTokens": 0
            },
            "extraUsageField": true
        }
    });
    let params_null_ctx = json!({
        "threadId": "thr-fid",
        "turnId": "turn-1",
        "tokenUsage": {
            "total": {
                "totalTokens": 20,
                "inputTokens": 12,
                "cachedInputTokens": 0,
                "cacheWriteInputTokens": 3,
                "outputTokens": 8,
                "reasoningOutputTokens": 0
            },
            "last": {
                "totalTokens": 10,
                "inputTokens": 6,
                "cachedInputTokens": 0,
                "cacheWriteInputTokens": 0,
                "outputTokens": 4,
                "reasoningOutputTokens": 0
            },
            "modelContextWindow": null
        }
    });
    let p1 = params_absent_ctx.clone();
    let p2 = params_null_ctx.clone();

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-fid");
        write_json(
            &mut ws,
            &json!({
                "method": "thread/tokenUsage/updated",
                "params": p1,
                "emittedAtMs": 1797805843406i64,
                "extraEnvelopeField": "envelope-kept"
            }),
        );
        write_json(
            &mut ws,
            &json!({ "method": "thread/tokenUsage/updated", "params": p2 }),
        );
        write_json(
            &mut ws,
            &json!({
                "method": "turn/completed",
                "params": { "threadId": "thr-fid", "turn": { "id": "turn-1", "status": "completed" } }
            }),
        );
        handle_unsubscribe(&mut ws, "thr-fid");
    });

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "session",
            "token-usage",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr-fid",
            "--turn",
            "turn-1",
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

    let res = &serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"];
    let updates = res["updates"].as_array().unwrap();
    assert_eq!(updates.len(), 2);

    // Update 1: cacheWriteInputTokens 0 vs absent, modelContextWindow absent, extra fields kept.
    assert_eq!(updates[0]["total"]["cache_write_input_tokens"], 0);
    assert!(updates[0]["last"]["cache_write_input_tokens"].is_null());
    assert!(updates[0]["model_context_window"].is_null());
    assert_eq!(updates[0]["params"], params_absent_ctx);
    assert!(updates[0]["params"]["tokenUsage"].get("modelContextWindow").is_none());
    assert!(updates[0]["params"]["tokenUsage"]["last"].get("cacheWriteInputTokens").is_none());
    assert_eq!(updates[0]["params"]["extraNotificationField"], "kept");
    assert_eq!(updates[0]["emitted_at_ms"], 1_797_805_843_406i64);
    assert_eq!(updates[0]["notification"]["emittedAtMs"], 1_797_805_843_406i64);
    assert_eq!(updates[0]["notification"]["extraEnvelopeField"], "envelope-kept");
    assert_eq!(updates[0]["notification"]["params"], params_absent_ctx);
    assert!(updates[1]["emitted_at_ms"].is_null());
    assert!(updates[1]["notification"].get("emittedAtMs").is_none());
    assert_eq!(updates[0]["params"]["tokenUsage"]["extraUsageField"], true);
    assert_eq!(updates[0]["params"]["tokenUsage"]["total"]["extraTotal"], 1);

    // Update 2: explicit modelContextWindow: null and cacheWriteInputTokens: 0 preserved distinctly.
    assert_eq!(updates[1]["total"]["cache_write_input_tokens"], 3);
    assert_eq!(updates[1]["last"]["cache_write_input_tokens"], 0);
    assert!(updates[1]["model_context_window"].is_null());
    assert_eq!(updates[1]["params"], params_null_ctx);
    assert_eq!(
        updates[1]["params"]["tokenUsage"].get("modelContextWindow"),
        Some(&Value::Null)
    );
    assert_eq!(
        updates[1]["params"]["tokenUsage"]["last"].get("cacheWriteInputTokens"),
        Some(&json!(0))
    );
}

#[test]
fn codex_session_token_usage_enforces_limit_and_sets_truncated() {
    let tmp = TempDir::new("limit");
    write_fake_codex(tmp.path(), "0.179.0");
    let sock = tmp.path().join("daemon.sock");

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-lim");

        write_json(
            &mut ws,
            &token_usage_notification("thr-lim", "t1", 10, 10, None),
        );
        write_json(
            &mut ws,
            &token_usage_notification("thr-lim", "t1", 20, 10, None),
        );
        write_json(
            &mut ws,
            &token_usage_notification("thr-lim", "t1", 30, 10, None),
        );

        handle_unsubscribe(&mut ws, "thr-lim");
    });

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "session",
            "token-usage",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr-lim",
            "--limit",
            "2",
            "--timeout-ms",
            "2000",
        ],
    );
    server.join().expect("server thread");
    assert!(out.status.success());

    let res = &serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"];
    assert_eq!(res["observed_count"], 2);
    assert_eq!(res["stop_reason"], "limit_reached");
    assert_eq!(res["truncated"], true);
    assert_eq!(res["latest"]["total"]["total_tokens"], 20);
    assert!(res["latest"]["model_context_window"].is_null());
}

#[test]
fn codex_session_token_usage_times_out_cleanly_with_null_latest() {
    let tmp = TempDir::new("timeout");
    write_fake_codex(tmp.path(), "0.179.0");
    let sock = tmp.path().join("daemon.sock");

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-idle");
        handle_unsubscribe(&mut ws, "thr-idle");
    });

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "session",
            "token-usage",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr-idle",
            "--timeout-ms",
            "80",
        ],
    );
    server.join().expect("server thread");
    assert!(out.status.success());

    let res = &serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"];
    assert_eq!(res["observed_count"], 0);
    assert_eq!(res["updates"], json!([]));
    assert!(res["latest"].is_null());
    assert_eq!(res["stop_reason"], "timeout");
    assert_eq!(res["truncated"], false);
    assert_eq!(res["subscription"]["unsubscribed"], true);
}

#[test]
fn codex_session_token_usage_refuses_cold_load_of_unloaded_thread() {
    let tmp = TempDir::new("unloaded");
    write_fake_codex(tmp.path(), "0.179.0");
    let sock = tmp.path().join("daemon.sock");
    let saw_resume = Arc::new(AtomicBool::new(false));
    let saw_resume_srv = Arc::clone(&saw_resume);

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
        if let Ok(Message::Text(text)) = ws.read()
            && text.contains("thread/resume")
        {
            saw_resume_srv.store(true, Ordering::SeqCst);
        }
    });

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "session",
            "token-usage",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr-cold",
        ],
    );
    server.join().expect("server thread");
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(!saw_resume.load(Ordering::SeqCst));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not loaded"), "stderr: {stderr}");
}

#[test]
fn codex_session_token_usage_aborts_passively_on_server_request() {
    let tmp = TempDir::new("passive");
    write_fake_codex(tmp.path(), "0.179.0");
    let sock = tmp.path().join("daemon.sock");
    let saw_reply = Arc::new(AtomicBool::new(false));
    let saw_reply_srv = Arc::clone(&saw_reply);

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-req");

        // Server initiates an approval request; passive observer must abort without replying.
        write_json(
            &mut ws,
            &json!({
                "id": 99,
                "method": "item/commandExecution/requestApproval",
                "params": { "threadId": "thr-req", "turnId": "t1", "itemId": "i1" }
            }),
        );
        if let Ok(Message::Text(_)) = ws.read() {
            saw_reply_srv.store(true, Ordering::SeqCst);
        }
    });

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "session",
            "token-usage",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr-req",
            "--timeout-ms",
            "1000",
        ],
    );
    server.join().expect("server thread");
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(
        !saw_reply.load(Ordering::SeqCst),
        "passive observer must never send a response or follow-up frame after a server request"
    );
}

#[test]
fn codex_session_token_usage_rejects_malformed_notification_payload() {
    let tmp = TempDir::new("malformed");
    write_fake_codex(tmp.path(), "0.179.0");
    let sock = tmp.path().join("daemon.sock");

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        handle_initialize(&mut ws);
        handle_loaded_read_and_resume(&mut ws, "thr-bad");

        write_json(
            &mut ws,
            &json!({
                "method": "thread/tokenUsage/updated",
                "params": {
                    "threadId": "thr-bad",
                    "turnId": "t1",
                    "tokenUsage": { "total": "not-an-object" }
                }
            }),
        );
        handle_unsubscribe(&mut ws, "thr-bad");
    });

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "session",
            "token-usage",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "thr-bad",
            "--timeout-ms",
            "1000",
        ],
    );
    server.join().expect("server thread");
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
}

#[test]
fn codex_session_token_usage_rejects_missing_socket_and_wrong_version() {
    let tmp = TempDir::new("neg");
    write_fake_codex(tmp.path(), "0.179.0");
    let missing = tmp.path().join("missing.sock");

    let out = run_harnctl(
        tmp.path(),
        &[
            "codex",
            "app-server",
            "session",
            "token-usage",
            "--socket",
            missing.to_str().unwrap(),
            "--thread",
            "thr-1",
        ],
    );
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(!missing.exists());

    // Wrong Codex version must fail before connecting.
    let tmp_old = TempDir::new("oldver");
    write_fake_codex(tmp_old.path(), "0.178.0");
    let out_old = run_harnctl(
        tmp_old.path(),
        &[
            "codex",
            "app-server",
            "session",
            "token-usage",
            "--socket",
            missing.to_str().unwrap(),
            "--thread",
            "thr-1",
        ],
    );
    assert!(!out_old.status.success());
    assert!(out_old.stdout.is_empty());
}
