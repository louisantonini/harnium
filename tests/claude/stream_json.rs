use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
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

fn run_with_version(version: &str, args: &[&str]) -> std::process::Output {
    let bin = temp_dir("claude-sj-bin");
    let cli = bin.join("claude");
    fs::write(&cli, format!("#!/bin/sh\necho '{version} (Claude Code)'\n")).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let out = Command::new(harnctl_bin())
        .arg("claude")
        .args(args)
        .env_clear()
        .env("PATH", &bin)
        .output()
        .unwrap();
    let _ = fs::remove_dir_all(bin);
    out
}

#[test]
fn stream_json_stop_task_encodes_control_request_and_gates_inputs_and_revision() {
    let out = run_with_version(
        env!("CLAUDE_REVISION"),
        &["stream-json", "stop-task", "req-1", "a1703062d229b42c4"],
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stderr.is_empty());
    let frame: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        frame,
        serde_json::json!({
            "type": "control_request",
            "request_id": "req-1",
            "request": {
                "subtype": "stop_task",
                "task_id": "a1703062d229b42c4"
            }
        })
    );

    for bad in [
        &["stream-json", "stop-task"][..],
        &["stream-json", "stop-task", "req-1"][..],
        &["stream-json", "stop-task", "   ", "a1703062d229b42c4"][..],
        &["stream-json", "stop-task", "req-1", "../escape"][..],
        &["stream-json", "stop-task", "req-1", "-flag"][..],
        &["stream-json", "stop-task", "req-1", "bad id"][..],
    ] {
        let failed = run_with_version(env!("CLAUDE_REVISION"), bad);
        assert!(!failed.status.success(), "expected failure for {bad:?}");
        assert!(failed.stdout.is_empty(), "expected no stdout on failure for {bad:?}");
    }

    let mismatched = run_with_version(
        "2.1.999",
        &["stream-json", "stop-task", "req-1", "a1703062d229b42c4"],
    );
    assert!(!mismatched.status.success());
    assert!(mismatched.stdout.is_empty());

    let caps = run_with_version(env!("CLAUDE_REVISION"), &["bindings"]);
    assert!(caps.status.success());
    let report: Value = serde_json::from_slice(&caps.stdout).unwrap();
    let stop = &report["result"]["interfaces"]["stream-json"]["stop_task"];
    assert_eq!(stop["implemented"], true);
    assert_eq!(stop["native_member"], "stop_task");
    assert_eq!(stop["command"], "stream-json stop-task");
    assert_eq!(stop["contract"]["effect"], "encode");
}
