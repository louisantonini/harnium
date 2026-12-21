//! Offline integration tests for `harnctl` contract descriptors and contextual help.
//!
//! Runs the compiled `harnctl` binary against disposable fake `--version` stubs in an isolated
//! temp `PATH` and never invokes real harness executables, user config, or network services.

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_harnctl");

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-{prefix}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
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

fn write_version_stub(dir: &Path, name: &str, version_output: &str) {
    let path = dir.join(name);
    let script = format!("#!/bin/sh\nprintf '%s\\n' '{version_output}'\n");
    fs::write(&path, script).expect("write stub");
    let mut perms = fs::metadata(&path).expect("stat stub").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).expect("chmod stub");
}

fn run_bindings(harness: &str, stub_name: &str, version_output: &str) -> Value {
    let temp = TempDir::new("contracts");
    write_version_stub(temp.path(), stub_name, version_output);
    let out = Command::new(BIN)
        .args([harness, "bindings"])
        .env("PATH", temp.path())
        .output()
        .expect("run harnctl bindings");
    assert!(
        out.status.success(),
        "{harness} bindings failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut envelope: Value =
        serde_json::from_slice(&out.stdout).expect("valid bindings JSON");
    envelope["result"].take()
}

fn input<'a>(binding: &'a Value, name: &str) -> &'a Value {
    binding["contract"]["inputs"]
        .as_array()
        .expect("inputs array")
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("missing input {name}"))
}

#[test]
fn antigravity_acp_turn_start_preserves_contextual_help_and_symmetric_conflicts() {
    let report = run_bindings("antigravity", "agy", "1.0.0");
    let turn_start = &report["interfaces"]["acp"]["acp.turn.prompt"];

    let session = input(turn_start, "session");
    let load_session = input(turn_start, "load-session");
    assert_eq!(session["conflicts"], json!(["load-session"]));
    assert_eq!(load_session["conflicts"], json!(["session"]));

    let session_desc = session["description"].as_str().expect("session description");
    assert!(
        session_desc.starts_with("Resume an existing session by ID without replaying history"),
        "unexpected session description: {session_desc}"
    );
    assert_ne!(
        session_desc,
        report["interfaces"]["acp"]["acp.session.resume"]["usage"]
            .as_str()
            .unwrap()
    );
    let load_desc = load_session["description"]
        .as_str()
        .expect("load-session description");
    assert!(
        load_desc.starts_with("Load an existing session by ID with history replay before prompting"),
        "unexpected load-session description: {load_desc}"
    );

    for name in ["model", "effort", "mode", "include-context", "cancel-grace-ms"] {
        assert!(
            input(turn_start, name)["description"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "expected description for {name}"
        );
    }

    let help = Command::new(BIN)
        .args(["antigravity", "acp", "turn", "start", "--help"])
        .env("PATH", "")
        .output()
        .expect("run acp turn start --help");
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("Resume an existing session by ID without replaying history"));
}

#[test]
fn claude_and_codex_bindings_emit_symmetric_conflicts_and_input_descriptions() {
    let claude = run_bindings("claude", "claude", "2.1.113");
    let launch = &claude["interfaces"]["cli"]["launch"];
    for name in [
        "system-prompt",
        "system-prompt-file",
        "append-system-prompt",
        "append-system-prompt-file",
    ] {
        let conflicts = input(launch, name)["conflicts"]
            .as_array()
            .expect("conflicts array");
        assert_eq!(conflicts.len(), 3, "{name} conflicts: {conflicts:?}");
    }

    let discover = &claude["interfaces"]["registry"]["session.discover"];
    assert_eq!(
        input(discover, "discover-inspector")["conflicts"],
        json!(["socket"])
    );
    assert_eq!(
        input(discover, "socket")["conflicts"],
        json!(["discover-inspector"])
    );

    let codex = run_bindings("codex", "codex", "codex-cli 0.179.0");
    let loaded = &codex["interfaces"]["app-server"]["session.thread.loaded.list"];
    assert_eq!(input(loaded, "socket")["conflicts"], json!(["codex-home"]));
    assert_eq!(input(loaded, "codex-home")["conflicts"], json!(["socket"]));

    let instances = &codex["interfaces"]["process"]["instance.process.list"];
    assert_eq!(
        input(instances, "codex-home")["conflicts"],
        json!(["socket"])
    );
    assert_eq!(
        input(instances, "socket")["conflicts"],
        json!(["codex-home"])
    );
}
