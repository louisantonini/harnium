use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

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
fn discover_fails_closed_on_invalid_project() {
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
