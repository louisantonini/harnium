use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};
use tungstenite::{Message, accept};

fn temp_dir(prefix: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(format!("/tmp/{prefix}-{}-{n}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    dir.canonicalize().unwrap()
}

fn harnctl_bin() -> &'static str {
    env!("CARGO_BIN_EXE_harnctl")
}

fn run_discover(config_dir: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
    let bin_dir = config_dir.parent().unwrap().join("fake-claude-bin");
    crate::install_version_only_claude(&bin_dir);
    let path = format!("{}:/usr/bin:/bin", bin_dir.display());
    Command::new(harnctl_bin())
        .args(["claude", "registry", "session", "discover"])
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", path)
        .env("HOME", config_dir)
        .env("TMPDIR", config_dir)
        .env("CLAUDE_CONFIG_DIR", config_dir)
        .output()
        .unwrap()
}

fn run_peer_features(config_dir: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
    let bin_dir = config_dir.parent().unwrap().join("fake-claude-bin");
    crate::install_version_only_claude(&bin_dir);
    let path = format!("{}:/usr/bin:/bin", bin_dir.display());
    Command::new(harnctl_bin())
        .args(["claude", "registry", "session", "peer-features"])
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", path)
        .env("HOME", config_dir)
        .env("TMPDIR", config_dir)
        .env("CLAUDE_CONFIG_DIR", config_dir)
        .output()
        .unwrap()
}

fn spawn_mock_inspector(
    socket_path: &Path,
    revision: Option<&str>,
    pid: Option<u64>,
) -> thread::JoinHandle<()> {
    let listener = UnixListener::bind(socket_path).unwrap();
    let rev = revision.map(str::to_owned);
    thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let Ok(mut ws) = accept(stream) else {
            return;
        };
        while let Ok(msg) = ws.read() {
            if msg.is_close() {
                break;
            }
            let Ok(text) = msg.to_text() else {
                continue;
            };
            let req: Value = serde_json::from_str(text).unwrap();
            let id = req["id"].as_u64().unwrap();
            let value = json!({
                "revision": rev,
                "pid": pid,
            });
            let reply = json!({
                "id": id,
                "result": {
                    "result": {
                        "type": "object",
                        "value": value,
                    }
                }
            });
            let _ = ws.send(Message::text(reply.to_string()));
        }
    })
}

#[test]
fn discover_empty_and_sanitized_stale_registry() {
    let root = temp_dir("cl-disc-empty");
    let config = root.join("cfg");
    let proj = root.join("proj");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&proj).unwrap();

    // Missing sessions/ directory returns an empty list cleanly.
    let out = run_discover(&config, &proj, &["--project", proj.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        body["meta"],
        json!({
            "harness": "claude",
            "namespace": "registry", "binding": "session.discover",
            "outcome": "observed"
        })
    );
    assert_eq!(body["result"]["project"], proj.to_string_lossy().as_ref());
    assert_eq!(body["result"]["sessions"], json!([]));

    // Populate stale, malformed, symlink, background, and sensitive .key files.
    let sessions = config.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(
        sessions.join("999999.deadbeef.key"),
        r#"{"peerToken":"secret-key-token"}"#,
    )
    .unwrap();
    fs::write(sessions.join("111111.json"), "not-json").unwrap();
    fs::write(
        sessions.join("999998.json"),
        json!({
            "pid": 999998,
            "sessionId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "cwd": proj,
            "procStart": "Sat Dec 19 21:00:00 2026",
            "kind": "interactive",
            "messagingSocketPath": "/tmp/cc-socks/999998.sock"
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        sessions.join("999997.json"),
        json!({
            "pid": 999997,
            "sessionId": "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
            "cwd": proj,
            "procStart": "Sat Dec 19 21:00:00 2026",
            "kind": "background"
        })
        .to_string(),
    )
    .unwrap();
    let target = root.join("outside.json");
    fs::write(&target, "{}").unwrap();
    symlink(&target, sessions.join("999996.json")).unwrap();

    let out = run_discover(&config, &proj, &["--project", proj.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!stdout.contains("secret-key-token"));
    assert!(!stdout.contains("/tmp/cc-socks/"));
    let body: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(body["result"]["sessions"], json!([]));
    assert_eq!(body["result"]["skipped"]["stale"], 1);
    assert_eq!(body["result"]["skipped"]["invalid"], 2);
    assert_eq!(body["result"]["skipped"]["other_kind"], 1);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn discover_fails_closed_on_invalid_project_and_socket_guards() {
    let root = temp_dir("cl-disc-guard");
    let config = root.join("cfg");
    let proj = root.join("proj");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&proj).unwrap();

    // Nonexistent project dir
    let missing_proj = root.join("missing");
    let out = run_discover(
        &config,
        &proj,
        &["--project", missing_proj.to_str().unwrap()],
    );
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());

    // Project path that is a file
    let file_proj = root.join("not-a-dir");
    fs::write(&file_proj, "hi").unwrap();
    let out = run_discover(&config, &proj, &["--project", file_proj.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());

    // Missing socket
    let missing_sock = root.join("missing.sock");
    let out = run_discover(
        &config,
        &proj,
        &["--socket", missing_sock.to_str().unwrap()],
    );
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());

    // Regular file instead of socket
    let not_sock = root.join("file.sock");
    fs::write(&not_sock, "not-a-socket").unwrap();
    let out = run_discover(&config, &proj, &["--socket", not_sock.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());

    // Non-0700 directory for socket
    let open_dir = root.join("open");
    fs::create_dir_all(&open_dir).unwrap();
    fs::set_permissions(&open_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let open_sock = open_dir.join("s.sock");
    let handle = spawn_mock_inspector(&open_sock, Some("2.1.332"), Some(424242));
    let out = run_discover(&config, &proj, &["--socket", open_sock.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    drop(handle);

    // Wrong launch revision fails closed
    let bad_rev_sock = root.join("badrev.sock");
    let handle = spawn_mock_inspector(&bad_rev_sock, Some("2.1.331"), Some(424242));
    let out = run_discover(
        &config,
        &proj,
        &["--socket", bad_rev_sock.to_str().unwrap()],
    );
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    handle.join().unwrap();

    // Missing PID fails closed
    let no_pid_sock = root.join("nopid.sock");
    let handle = spawn_mock_inspector(&no_pid_sock, Some("2.1.332"), None);
    let out = run_discover(&config, &proj, &["--socket", no_pid_sock.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    handle.join().unwrap();

    // Valid mock inspector succeeds with empty sessions list
    let ok_sock = root.join("ok.sock");
    let handle = spawn_mock_inspector(&ok_sock, Some("2.1.332"), Some(424242));
    let out = run_discover(
        &config,
        &proj,
        &[
            "--project",
            proj.to_str().unwrap(),
            "--socket",
            ok_sock.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["result"]["sessions"], json!([]));
    handle.join().unwrap();

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn peer_features_fails_closed_on_invalid_or_stale_registry_inputs() {
    let root = temp_dir("cl-peer-guard");
    let config = root.join("cfg");
    let proj = root.join("proj");
    let sessions = config.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::create_dir_all(&proj).unwrap();

    // Missing/empty/extra arguments fail closed before/during lookup.
    for bad_args in [
        &[][..],
        &["--instance", ""],
        &["--instance", "interactive:999998:missing"],
        &["--instance=interactive:999998:missing", "--bogus"],
    ] {
        let out = run_peer_features(&config, &proj, bad_args);
        assert!(!out.status.success(), "expected failure for {bad_args:?}");
        assert!(out.stdout.is_empty());
    }

    // Stale record and .key secret file must not match or leak.
    fs::write(
        sessions.join("999998.deadbeef.key"),
        r#"{"peerToken":"secret-key-token"}"#,
    )
    .unwrap();
    fs::write(
        sessions.join("999998.json"),
        json!({
            "pid": 999998,
            "sessionId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "cwd": proj,
            "procStart": "Sat Dec 19 21:00:00 2026",
            "kind": "bg",
            "peerProtocol": 1,
            "peerFeatures": ["notify_idle"],
            "messagingSocketPath": "/tmp/cc-socks/999998.sock"
        })
        .to_string(),
    )
    .unwrap();
    let stale = run_peer_features(
        &config,
        &proj,
        &["--instance", "bg:999998:aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"],
    );
    assert!(!stale.status.success());
    assert!(stale.stdout.is_empty());
    let err = String::from_utf8_lossy(&stale.stderr);
    assert!(!err.contains("secret-key-token"));
    assert!(!err.contains("/tmp/cc-socks/"));

    // Symlinked sessions dir fails closed.
    let link_cfg = root.join("link-cfg");
    fs::create_dir_all(&link_cfg).unwrap();
    symlink(&sessions, link_cfg.join("sessions")).unwrap();
    let sym = run_peer_features(
        &link_cfg,
        &proj,
        &["--instance", "bg:999998:aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"],
    );
    assert!(!sym.status.success());
    assert!(sym.stdout.is_empty());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn discover_inspector_cli_guards_and_help() {
    let root = temp_dir("cl-disc-optin");
    let config = root.join("cfg");
    let proj = root.join("proj");
    let sessions = config.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::create_dir_all(&proj).unwrap();

    // Help exposes --discover-inspector and --instance without breaking registry help.
    let bin_dir = root.join("fake-claude-bin");
    crate::install_version_only_claude(&bin_dir);
    let help = Command::new(harnctl_bin())
        .args(["claude", "registry", "session", "discover", "--help"])
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin_dir.display()))
        .output()
        .unwrap();
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--discover-inspector"), "{help_text}");
    assert!(help_text.contains("--instance"), "{help_text}");

    let sock = root.join("s.sock");
    let _ = spawn_mock_inspector(&sock, Some("2.1.332"), Some(424242));

    // --discover-inspector requires --project or --instance and conflicts with --socket.
    for bad in [
        &["--discover-inspector"][..],
        &["--discover-inspector", "--socket", sock.to_str().unwrap()][..],
        &[
            "--project",
            proj.to_str().unwrap(),
            "--discover-inspector",
            "--socket",
            sock.to_str().unwrap(),
        ][..],
        &["--discover-inspector", "--instance", ""][..],
    ] {
        let out = run_discover(&config, &proj, bad);
        assert!(!out.status.success(), "expected failure for {bad:?}");
        assert!(out.stdout.is_empty());
    }

    // Stale registry + .key secret file must not leak and returns empty sessions cleanly.
    fs::write(
        sessions.join("999998.deadbeef.key"),
        r#"{"peerToken":"secret-optin-token"}"#,
    )
    .unwrap();
    fs::write(
        sessions.join("999998.json"),
        json!({
            "pid": 999998,
            "sessionId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "cwd": proj,
            "procStart": "Sat Dec 19 21:00:00 2026",
            "kind": "interactive",
            "messagingSocketPath": "/tmp/cc-socks/999998.sock"
        })
        .to_string(),
    )
    .unwrap();

    for ok_args in [
        &["--project", proj.to_str().unwrap(), "--discover-inspector"][..],
        &[
            "--instance",
            "interactive:999998:aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "--discover-inspector",
        ][..],
    ] {
        let out = run_discover(&config, &proj, ok_args);
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(!stdout.contains("secret-optin-token"));
        assert!(!stdout.contains("/tmp/cc-socks/"));
        let body: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(body["result"]["sessions"], json!([]));
        assert_eq!(body["result"]["skipped"]["stale"], 1);
    }

    let _ = fs::remove_dir_all(&root);
}
