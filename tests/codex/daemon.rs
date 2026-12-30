use super::support::interfaces::daemon;
use daemon::{CODEX_REQUIREMENT, Config, DaemonClient, Error, RequestId};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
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
        // Keep path short so Unix domain socket paths stay well under macOS sun_path limit (104 bytes).
        let dir = PathBuf::from("/tmp").join(format!("hc-{prefix}-{}-{n}-{:x}", std::process::id(), nanos % 0xffff_ffff));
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

#[test]
fn connect_handshake_notifications_and_loaded_list() {
    let dir = TempDir::new("ok");
    let sock = dir.path().join("daemon.sock");

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        let init = read_json(&mut ws);
        assert!(init.get("jsonrpc").is_none());
        assert_eq!(init["id"], 1);
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["clientInfo"]["name"], "harnium");
        assert_eq!(init["params"]["capabilities"]["experimentalApi"], false);

        write_json(
            &mut ws,
            &json!({
                "id": 1,
                "result": {
                    "userAgent": "codex_app_server_daemon/0.179.0 (macOS; arm64)",
                    "codexHome": "/tmp/mock-codex-home",
                    "platformFamily": "unix",
                    "platformOs": "macos"
                }
            }),
        );

        let initialized = read_json(&mut ws);
        assert_eq!(initialized["method"], "initialized");
        assert!(initialized.get("id").is_none());

        let list1 = read_json(&mut ws);
        assert_eq!(list1["method"], "thread/loaded/list");
        assert_eq!(list1["params"], json!({}));

        // Emit an unsolicited notification before replying to verify notification skipping.
        write_json(
            &mut ws,
            &json!({
                "method": "remoteControl/status/changed",
                "params": { "status": "disabled" },
                "emittedAtMs": 1797805843400i64,
                "extraEnvelopeKey": "kept"
            }),
        );
        write_json(
            &mut ws,
            &json!({
                "id": list1["id"],
                "result": {
                    "data": ["thr-a", "thr-b"],
                    "nextCursor": null
                }
            }),
        );

        let list2 = read_json(&mut ws);
        assert_eq!(list2["method"], "thread/loaded/list");
        assert_eq!(list2["params"], json!({ "cursor": "thr-a", "limit": 1 }));
        write_json(
            &mut ws,
            &json!({
                "id": list2["id"],
                "result": {
                    "data": ["thr-b"],
                    "nextCursor": "thr-b"
                }
            }),
        );
    });

    let mut client = DaemonClient::connect(sock.to_str().unwrap(), Config::default()).unwrap();
    assert_eq!(client.socket_path(), fs::canonicalize(dir.path()).unwrap().join("daemon.sock"));
    assert!(
        crate::compatibility::allows(CODEX_REQUIREMENT, &client.initialize_response().version),
        "unexpected daemon version {}",
        client.initialize_response().version
    );
    assert_eq!(client.initialize_response().codex_home, "/tmp/mock-codex-home");

    let first = client.thread_loaded_list(None, None).unwrap();
    assert_eq!(first.data, vec!["thr-a", "thr-b"]);
    assert_eq!(first.next_cursor, None);

    let notifications = client.drain_notifications();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].method, "remoteControl/status/changed");
    assert_eq!(notifications[0].emitted_at_ms(), Some(1_797_805_843_400));
    assert_eq!(notifications[0].extra.get("extraEnvelopeKey"), Some(&json!("kept")));

    let second = client.thread_loaded_list(Some("thr-a"), Some(1)).unwrap();
    assert_eq!(second.data, vec!["thr-b"]);
    assert_eq!(second.next_cursor.as_deref(), Some("thr-b"));

    client.close();
    server.join().unwrap();
}

#[test]
fn rejects_mismatched_daemon_revision() {
    let dir = TempDir::new("rev");
    let sock = dir.path().join("daemon.sock");

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        let init = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": init["id"],
                "result": {
                    "userAgent": "codex_app_server_daemon/0.0.0",
                    "codexHome": "/tmp/mock",
                    "platformFamily": "unix",
                    "platformOs": "macos"
                }
            }),
        );
    });

    let err = DaemonClient::connect(sock.to_str().unwrap(), Config::default())
        .err()
        .expect("expected revision mismatch error");
    assert!(
        matches!(err, Error::UnsupportedRevision { ref expected, ref actual } if expected == CODEX_REQUIREMENT && actual == "0.0.0"),
        "unexpected error: {err}"
    );
    server.join().unwrap();
}

#[test]
fn fails_closed_on_unexpected_server_request() {
    let dir = TempDir::new("sreq");
    let sock = dir.path().join("daemon.sock");

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        let init = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": init["id"],
                "result": {
                    "userAgent": "codex_app_server_daemon/0.179.0",
                    "codexHome": "/tmp/mock",
                    "platformFamily": "unix",
                    "platformOs": "macos"
                }
            }),
        );
        let _initialized = read_json(&mut ws);
        let _req = read_json(&mut ws);

        write_json(
            &mut ws,
            &json!({
                "id": 99,
                "method": "item/commandExecution/requestApproval",
                "params": { "threadId": "thr-1" }
            }),
        );
        let rejection = read_json(&mut ws);
        assert_eq!(rejection["id"], 99);
        assert_eq!(rejection["error"]["code"], -32601);
    });

    let mut client = DaemonClient::connect(sock.to_str().unwrap(), Config::default()).unwrap();
    let err = client
        .thread_loaded_list(None, None)
        .expect_err("expected server request failure");
    assert!(
        matches!(err, Error::ServerRequest { id: RequestId::Integer(99), ref method, .. } if method == "item/commandExecution/requestApproval"),
        "unexpected error: {err}"
    );
    client.close();
    server.join().unwrap();
}

#[test]
fn times_out_when_daemon_stalls() {
    let dir = TempDir::new("to");
    let sock = dir.path().join("daemon.sock");

    let server = spawn_mock_ws_server(&sock, |mut ws| {
        let init = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": init["id"],
                "result": {
                    "userAgent": "codex_app_server_daemon/0.179.0",
                    "codexHome": "/tmp/mock",
                    "platformFamily": "unix",
                    "platformOs": "macos"
                }
            }),
        );
        let _initialized = read_json(&mut ws);
        let _req = read_json(&mut ws);
        thread::sleep(Duration::from_millis(400));
    });

    let cfg = Config {
        timeout: Duration::from_millis(120),
        ..Config::default()
    };
    let mut client = DaemonClient::connect(sock.to_str().unwrap(), cfg).unwrap();
    let err = client
        .thread_loaded_list(None, None)
        .expect_err("expected timeout");
    assert!(matches!(err, Error::Timeout { ref method, .. } if method == "thread/loaded/list"));
    client.close();
    server.join().unwrap();
}

#[test]
fn rejects_missing_stale_non_socket_and_insecure_paths() {
    let dir = TempDir::new("sec");

    // 1. Missing socket path must fail and never auto-create anything.
    let missing = dir.path().join("missing.sock");
    let err = DaemonClient::connect(missing.to_str().unwrap(), Config::default())
        .err()
        .expect("missing socket must fail");
    assert!(matches!(err, Error::InvalidSocket(_)), "{err}");
    assert!(!missing.exists());

    // 2. Regular file is rejected.
    let regular = dir.path().join("regular.sock");
    fs::write(&regular, b"not a socket").unwrap();
    let err = DaemonClient::connect(regular.to_str().unwrap(), Config::default())
        .err()
        .expect("regular file must fail");
    assert!(matches!(err, Error::InvalidSocket(_)), "{err}");

    // 3. Stale socket (listener closed) is rejected.
    let stale = dir.path().join("stale.sock");
    {
        let _listener = UnixListener::bind(&stale).unwrap();
        fs::set_permissions(&stale, fs::Permissions::from_mode(0o600)).unwrap();
    }
    // A concurrent process spawn can briefly retain the listener on macOS.
    // Establish the stale-socket precondition before testing the client.
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match UnixStream::connect(&stale) {
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => break,
            Ok(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            other => panic!("expected a stale socket, got {other:?}"),
        }
    }
    let err = DaemonClient::connect(stale.to_str().unwrap(), Config::default())
        .err()
        .expect("stale socket must fail");
    assert!(matches!(err, Error::InvalidSocket(_)), "{err}");

    // 4. Symlink to a socket in a non-0700 directory is rejected.
    let loose_dir = dir.path().join("loose");
    fs::create_dir(&loose_dir).unwrap();
    fs::set_permissions(&loose_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let loose_sock = loose_dir.join("real.sock");
    let _loose_listener = UnixListener::bind(&loose_sock).unwrap();
    fs::set_permissions(&loose_sock, fs::Permissions::from_mode(0o600)).unwrap();
    let bad_link = dir.path().join("bad.sock");
    std::os::unix::fs::symlink(&loose_sock, &bad_link).unwrap();
    let err = DaemonClient::connect(bad_link.to_str().unwrap(), Config::default())
        .err()
        .expect("symlink to non-0700 target dir must fail");
    assert!(matches!(err, Error::InvalidSocket(_)), "{err}");

    // 5. Symlink to a regular file is rejected.
    let link_to_file = dir.path().join("file-link.sock");
    std::os::unix::fs::symlink(&regular, &link_to_file).unwrap();
    let err = DaemonClient::connect(link_to_file.to_str().unwrap(), Config::default())
        .err()
        .expect("symlink to regular file must fail");
    assert!(matches!(err, Error::InvalidSocket(_)), "{err}");
}

#[test]
fn accepts_valid_symlink_to_private_0700_dir_socket() {
    let dir = TempDir::new("sym");
    let priv_dir = dir.path().join("priv");
    fs::create_dir(&priv_dir).unwrap();
    fs::set_permissions(&priv_dir, fs::Permissions::from_mode(0o700)).unwrap();

    let real_sock = priv_dir.join("physical.sock");
    let link_sock = dir.path().join("rendezvous.sock");
    let server = spawn_mock_ws_server(&real_sock, |mut ws| {
        let init = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": init["id"],
                "result": {
                    "userAgent": "codex_app_server_daemon/0.179.0",
                    "codexHome": "/tmp/mock",
                    "platformFamily": "unix",
                    "platformOs": "macos"
                }
            }),
        );
        let _initialized = read_json(&mut ws);
        let list = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": list["id"],
                "result": { "data": ["thr-sym-1"], "nextCursor": null }
            }),
        );
    });
    std::os::unix::fs::symlink(&real_sock, &link_sock).unwrap();

    let mut client = DaemonClient::connect(link_sock.to_str().unwrap(), Config::default()).unwrap();
    let loaded = client.thread_loaded_list(None, None).unwrap();
    assert_eq!(loaded.data, vec!["thr-sym-1"]);
    client.close();
    server.join().unwrap();
}

#[test]
#[ignore = "requires installed Codex for an isolated local app-server"]
fn real_isolated_codex_daemon_loaded_thread_discovery() {
    let dir = TempDir::new("real");
    let home = dir.path().join("home");
    let codex_home = dir.path().join("codex_home");
    let proj = dir.path().join("proj");
    let sock_dir = dir.path().join("sock");
    for p in [&home, &codex_home, &proj, &sock_dir] {
        fs::create_dir_all(p).unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(
        codex_home.join("config.toml"),
        format!(
            r#"
model_provider = "local_mock"
model = "default-local-model"
check_for_update_on_startup = false

[analytics]
enabled = false

[feedback]
enabled = false

[model_providers.local_mock]
name = "Local Mock"
base_url = "http://127.0.0.1:1/v1"
requires_openai_auth = false

[projects."{}"]
trust_level = "trusted"
"#,
            proj.display()
        ),
    )
    .unwrap();

    let sock_path = sock_dir.join("daemon.sock");
    let path_env = std::env::var("PATH").unwrap_or_default();
    let child = Command::new("codex")
        .args([
            "app-server",
            "--listen",
            &format!("unix://{}", sock_path.display()),
        ])
        .current_dir(&proj)
        .env_clear()
        .env("PATH", &path_env)
        .env("HOME", &home)
        .env("TMPDIR", dir.path())
        .env("CODEX_HOME", &codex_home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn isolated codex app-server daemon");

    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Ok(pid) = i32::try_from(self.0.id()) {
                // SAFETY: sending SIGTERM to our own unreaped direct child.
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if matches!(self.0.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _guard = ChildGuard(child);

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !sock_path.exists() {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(sock_path.exists(), "isolated daemon socket did not appear");

    // 1. Fresh isolated daemon has zero loaded threads.
    let mut reader = DaemonClient::connect(sock_path.to_str().unwrap(), Config::default()).unwrap();
    assert!(
        crate::compatibility::allows(CODEX_REQUIREMENT, &reader.initialize_response().version),
        "unexpected daemon version {}",
        reader.initialize_response().version
    );
    let empty = reader.thread_loaded_list(None, None).unwrap();
    assert!(empty.data.is_empty());
    assert_eq!(empty.next_cursor, None);

    // 2. Start an ephemeral thread via a separate client on the same isolated daemon.
    let mut starter = DaemonClient::connect(sock_path.to_str().unwrap(), Config::default()).unwrap();
    let started = starter
        .request_raw(
            "thread/start",
            Some(json!({
                "cwd": proj.display().to_string(),
                "ephemeral": true
            })),
        )
        .unwrap();
    let thread_id = started["thread"]["id"]
        .as_str()
        .expect("started thread id")
        .to_owned();

    // 3. Our read-only reader discovers the running thread.
    let loaded = reader.thread_loaded_list(None, None).unwrap();
    assert_eq!(loaded.data, vec![thread_id]);
    assert_eq!(loaded.next_cursor, None);

    reader.close();
    starter.close();
}
