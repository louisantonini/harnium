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
        // Keep path short so Unix domain socket paths stay under macOS sun_path limit (104 bytes).
        let dir = PathBuf::from("/tmp").join(format!(
            "hc-bg-{prefix}-{}-{n}-{:x}",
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
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))
        .expect("chmod 0600 socket");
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

fn complete_experimental_handshake(ws: &mut WebSocket<UnixStream>, version: &str, codex_home: &str) {
    let init = read_json(ws);
    assert!(init.get("jsonrpc").is_none());
    assert_eq!(init["id"], 1);
    assert_eq!(init["method"], "initialize");
    assert_eq!(init["params"]["clientInfo"]["name"], "harnctl");
    assert_eq!(init["params"]["capabilities"]["experimentalApi"], true);

    write_json(
        ws,
        &json!({
            "id": 1,
            "result": {
                "userAgent": format!("codex_app_server_daemon/{version} (macOS; arm64)"),
                "codexHome": codex_home,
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
fn lists_populated_background_terminals_with_pagination_notifications_and_trace() {
    let dir = TempDir::new("ok");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let trace_path = dir.path().join("trace.jsonl");
    fs::File::create(&trace_path).expect("create trace file");
    let expected_home = dir.path().display().to_string();
    let expected_home_srv = expected_home.clone();

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        complete_experimental_handshake(&mut ws, "0.179.0", &expected_home_srv);

        let req = read_json(&mut ws);
        assert_eq!(req["method"], "thread/backgroundTerminals/list");
        assert_eq!(
            req["params"],
            json!({
                "threadId": "01950000-0000-7000-8000-000000000010",
                "cursor": "1",
                "limit": 2
            })
        );

        // Interleave an unsolicited notification before replying.
        write_json(
            &mut ws,
            &json!({
                "method": "remoteControl/status/changed",
                "params": { "status": "disabled" }
            }),
        );

        write_json(
            &mut ws,
            &json!({
                "id": req["id"],
                "result": {
                    "data": [
                        {
                            "itemId": "call_001",
                            "processId": "2",
                            "command": "npm run dev",
                            "cwd": "/tmp/mock-project",
                            "osPid": 43210,
                            "cpuPercent": 2.5,
                            "rssKb": 16384
                        },
                        {
                            "itemId": "call_002",
                            "processId": "3",
                            "command": "tail -f server.log",
                            "cwd": "/tmp/mock-project",
                            "osPid": null,
                            "cpuPercent": null,
                            "rssKb": null
                        }
                    ],
                    "nextCursor": "3"
                }
            }),
        );
    });

    let trace_arg = format!("--trace={}", trace_path.display());
    let output = run_harnctl(
        dir.path(),
        &[
            "codex",
            &trace_arg,
            "app-server",
            "session",
            "background-terminals",
            "list",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "01950000-0000-7000-8000-000000000010",
            "--cursor",
            "1",
            "--limit",
            "2",
        ],
    );
    server.join().unwrap();

    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());

    let payload: Value = serde_json::from_slice(&output.stdout).expect("parse cli json");
    assert_eq!(
        payload["meta"],
        json!({
            "harness": "codex",
            "namespace": "app-server", "binding": "session.thread.background_terminals.list",
            "implementation": "daemon",
            "outcome": "observed"
        })
    );
    assert_eq!(
        payload["result"]["thread_id"],
        "01950000-0000-7000-8000-000000000010"
    );
    assert_eq!(payload["result"]["next_cursor"], "3");
    assert_eq!(payload["result"]["daemon"]["version"], "0.179.0");
    assert_eq!(payload["result"]["daemon"]["codex_home"], expected_home);
    assert_eq!(
        payload["result"]["terminals"],
        json!([
            {
                "item_id": "call_001",
                "process_id": "2",
                "command": "npm run dev",
                "cwd": "/tmp/mock-project",
                "os_pid": 43210,
                "cpu_percent": 2.5,
                "rss_kb": 16384
            },
            {
                "item_id": "call_002",
                "process_id": "3",
                "command": "tail -f server.log",
                "cwd": "/tmp/mock-project",
                "os_pid": null,
                "cpu_percent": null,
                "rss_kb": null
            }
        ])
    );

    let trace_line = fs::read_to_string(&trace_path).expect("read trace");
    let receipt: Value = serde_json::from_str(trace_line.trim()).expect("parse trace json");
    assert_eq!(receipt, payload["meta"]);
}

#[test]
fn lists_empty_background_terminals_omitting_optional_params() {
    let dir = TempDir::new("empty");
    write_fake_codex(dir.path(), "0.179.0");
    let sock = dir.path().join("daemon.sock");
    let home_str = dir.path().display().to_string();

    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        complete_experimental_handshake(&mut ws, "0.179.0", &home_str);
        let req = read_json(&mut ws);
        assert_eq!(req["method"], "thread/backgroundTerminals/list");
        assert_eq!(
            req["params"],
            json!({ "threadId": "01950000-0000-7000-8000-000000000011" })
        );
        write_json(
            &mut ws,
            &json!({
                "id": req["id"],
                "result": {
                    "data": [],
                    "nextCursor": null
                }
            }),
        );
    });

    let output = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "session",
            "background-terminals",
            "list",
            "--socket",
            sock.to_str().unwrap(),
            "--thread",
            "01950000-0000-7000-8000-000000000011",
        ],
    );
    server.join().unwrap();

    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("parse json");
    assert_eq!(payload["result"]["terminals"], json!([]));
    assert_eq!(payload["result"]["next_cursor"], Value::Null);
}

#[test]
fn propagates_unloaded_thread_rpc_error_and_rejects_malformed_response() {
    let dir = TempDir::new("err");
    write_fake_codex(dir.path(), "0.179.0");

    // 1. Daemon reports unloaded/unknown thread via JSON-RPC error.
    let sock1 = dir.path().join("unloaded.sock");
    let home1 = dir.path().display().to_string();
    let server1 = spawn_mock_ws_server(&sock1, move |mut ws| {
        complete_experimental_handshake(&mut ws, "0.179.0", &home1);
        let req = read_json(&mut ws);
        assert_eq!(req["method"], "thread/backgroundTerminals/list");
        write_json(
            &mut ws,
            &json!({
                "id": req["id"],
                "error": {
                    "code": -32600,
                    "message": "thread not found: 01950000-0000-7000-8000-000000000099"
                }
            }),
        );
    });

    let out1 = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "session",
            "background-terminals",
            "list",
            "--socket",
            sock1.to_str().unwrap(),
            "--thread",
            "01950000-0000-7000-8000-000000000099",
        ],
    );
    server1.join().unwrap();
    assert!(!out1.status.success());
    assert!(out1.stdout.is_empty());
    let err1 = String::from_utf8_lossy(&out1.stderr);
    assert!(err1.contains("thread not found"), "stderr={err1}");

    // 2. Malformed response shape from daemon fails closed.
    let sock2 = dir.path().join("bad.sock");
    let home2 = dir.path().display().to_string();
    let server2 = spawn_mock_ws_server(&sock2, move |mut ws| {
        complete_experimental_handshake(&mut ws, "0.179.0", &home2);
        let req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": req["id"],
                "result": {
                    "data": [{
                        "itemId": "call_bad",
                        "processId": "1",
                        "command": "sleep 1",
                        "cwd": "/tmp",
                        "osPid": "not-an-int",
                        "cpuPercent": null,
                        "rssKb": null
                    }],
                    "nextCursor": null
                }
            }),
        );
    });

    let out2 = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "session",
            "background-terminals",
            "list",
            "--socket",
            sock2.to_str().unwrap(),
            "--thread",
            "01950000-0000-7000-8000-000000000012",
        ],
    );
    server2.join().unwrap();
    assert!(!out2.status.success());
    assert!(out2.stdout.is_empty());
    let err2 = String::from_utf8_lossy(&out2.stderr);
    assert!(err2.contains("osPid"), "stderr={err2}");
}

#[test]
fn rejects_invalid_args_missing_socket_and_version_mismatch() {
    let dir = TempDir::new("val");
    write_fake_codex(dir.path(), "0.179.0");
    let missing = dir.path().join("missing.sock");

    // Missing socket must fail and never auto-create anything.
    let out_missing = run_harnctl(
        dir.path(),
        &[
            "codex",
            "app-server",
            "session",
            "background-terminals",
            "list",
            "--socket",
            missing.to_str().unwrap(),
            "--thread",
            "thr-1",
        ],
    );
    assert!(!out_missing.status.success());
    assert!(out_missing.stdout.is_empty());
    assert!(!missing.exists());

    // Client-side validation rejects bad thread/limit/cursor before connecting.
    for bad_args in [
        vec!["--socket", missing.to_str().unwrap(), "--thread", ""],
        vec!["--socket", missing.to_str().unwrap(), "--thread", "bad id"],
        vec![
            "--socket",
            missing.to_str().unwrap(),
            "--thread",
            "thr-1",
            "--limit",
            "0",
        ],
        vec![
            "--socket",
            missing.to_str().unwrap(),
            "--thread",
            "thr-1",
            "--cursor",
            "",
        ],
    ] {
        let mut args = vec!["codex", "app-server", "session", "background-terminals", "list"];
        args.extend(bad_args);
        let out = run_harnctl(dir.path(), &args);
        assert!(!out.status.success(), "args={args:?}");
        assert!(out.stdout.is_empty());
    }

    // Revision mismatch on installed Codex CLI rejects before connecting.
    let old_dir = TempDir::new("old");
    write_fake_codex(old_dir.path(), "0.178.0");
    let out_old = run_harnctl(
        old_dir.path(),
        &[
            "codex",
            "app-server",
            "session",
            "background-terminals",
            "list",
            "--socket",
            missing.to_str().unwrap(),
            "--thread",
            "thr-1",
        ],
    );
    assert!(!out_old.status.success());
    assert!(out_old.stdout.is_empty());
}
