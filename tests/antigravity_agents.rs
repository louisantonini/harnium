//! Synthetic fake-argv integration tests for Antigravity CLI `cli agent list`
//! (`extensions.agent.list`) and `cli model list` (`models.list`).
//!
//! Verification scope: exercises the compiled `harnctl` binary end-to-end against a disposable fake
//! `agy` script in an isolated temporary `PATH` and `HOME`. Never invokes real `agy` or
//! `antigravity`, never accesses user data, accounts, sessions, browsers, or external networks.

use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const HARNCTL_BIN: &str = env!("CARGO_BIN_EXE_harnctl");

struct FakeAgyFixture {
    root: PathBuf,
    bin_dir: PathBuf,
    home_dir: PathBuf,
    log_path: PathBuf,
    trace_path: PathBuf,
}

impl FakeAgyFixture {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "harnctl-agy-agents-{label}-{}-{n}-{nanos}",
            std::process::id()
        ));
        let bin_dir = root.join("bin");
        let home_dir = root.join("home");
        let log_path = root.join("argv.log");
        let trace_path = root.join("trace.jsonl");
        fs::create_dir_all(&bin_dir).expect("create fake bin dir");
        fs::create_dir_all(&home_dir).expect("create fake home dir");
        fs::write(&log_path, "").expect("init log file");
        fs::write(&trace_path, "").expect("init trace file");

        // Uses only POSIX sh builtins so PATH can contain exclusively `bin_dir`.
        let script = r#"#!/bin/sh
if [ -n "$FAKE_AGY_LOG" ]; then
    printf 'argc=%s' "$#" >> "$FAKE_AGY_LOG"
    for a in "$@"; do
        printf '|%s' "$a" >> "$FAKE_AGY_LOG"
    done
    printf '\n' >> "$FAKE_AGY_LOG"
fi
if [ "$#" -eq 1 ] && [ "$1" = "--version" ]; then
    printf '%s\n' "${FAKE_AGY_VERSION:-1.5.31}"
    exit 0
fi
if [ "$#" -eq 1 ] && [ "$1" = "agents" ]; then
    printf 'FAKE_AGENTS_STDOUT\n'
    printf 'FAKE_AGENTS_STDERR\n' >&2
    exit "${FAKE_AGY_EXIT:-0}"
fi
if [ "$#" -eq 1 ] && [ "$1" = "models" ]; then
    printf 'FAKE_MODELS_STDOUT\n'
    printf 'FAKE_MODELS_STDERR\n' >&2
    exit "${FAKE_AGY_EXIT:-0}"
fi
printf 'unexpected fake agy invocation: argc=%s\n' "$#" >&2
exit 99
"#;
        let agy_path = bin_dir.join("agy");
        fs::write(&agy_path, script).expect("write fake agy");
        fs::set_permissions(&agy_path, fs::Permissions::from_mode(0o700)).expect("chmod fake agy");

        Self {
            root,
            bin_dir,
            home_dir,
            log_path,
            trace_path,
        }
    }

    fn run(&self, args: &[&str], version: &str, exit_code: u8) -> Output {
        let mut cmd = Command::new(HARNCTL_BIN);
        cmd.env_clear()
            .env("PATH", &self.bin_dir)
            .env("HOME", &self.home_dir)
            .env("XDG_CONFIG_HOME", &self.home_dir)
            .env("XDG_CACHE_HOME", &self.home_dir)
            .env("BROWSER", "/usr/bin/false")
            .env("FAKE_AGY_LOG", &self.log_path)
            .env("FAKE_AGY_VERSION", version)
            .env("FAKE_AGY_EXIT", exit_code.to_string())
            .current_dir(&self.home_dir)
            .arg("antigravity")
            .arg(format!("--trace={}", self.trace_path.display()))
            .args(args);
        cmd.output().expect("spawn harnctl")
    }

    fn log_lines(&self) -> Vec<String> {
        read_non_empty_lines(&self.log_path)
    }

    fn trace_records(&self) -> Vec<Value> {
        read_non_empty_lines(&self.trace_path)
            .into_iter()
            .map(|line| serde_json::from_str(&line).expect("parse trace json"))
            .collect()
    }
}

impl Drop for FakeAgyFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn read_non_empty_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .expect("read fixture file")
        .lines()
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

#[test]
fn agent_list_hands_off_exact_agy_agents_argv_streams_and_trace() {
    let fixture = FakeAgyFixture::new("agent-list");
    let output = fixture.run(&["cli", "agent", "list"], "1.5.31", 0);

    assert!(
        output.status.success(),
        "expected success, stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "FAKE_AGENTS_STDOUT\n"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "FAKE_AGENTS_STDERR\n"
    );
    assert_eq!(
        fixture.log_lines(),
        vec!["argc=1|--version", "argc=1|agents"]
    );

    let trace = fixture.trace_records();
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0]["harness"], "antigravity");
    assert_eq!(trace[0]["capability"], "extensions.agent.list");
    assert_eq!(trace[0]["implementation"], "cli");
    assert_eq!(trace[0]["outcome"], "handoff_requested");
}

#[test]
fn model_list_hands_off_exact_agy_models_argv_streams_and_trace() {
    let fixture = FakeAgyFixture::new("model-list");
    let output = fixture.run(&["cli", "model", "list"], "1.5.31", 0);

    assert!(
        output.status.success(),
        "expected success, stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "FAKE_MODELS_STDOUT\n"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "FAKE_MODELS_STDERR\n"
    );
    assert_eq!(
        fixture.log_lines(),
        vec!["argc=1|--version", "argc=1|models"]
    );

    let trace = fixture.trace_records();
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0]["harness"], "antigravity");
    assert_eq!(trace[0]["capability"], "models.list");
    assert_eq!(trace[0]["implementation"], "cli");
    assert_eq!(trace[0]["outcome"], "handoff_requested");
}

#[test]
fn native_handoff_preserves_nonzero_exit_status() {
    for (label, cmd_args, expected_agy_arg, expected_stdout) in [
        (
            "agent-exit",
            &["cli", "agent", "list"][..],
            "agents",
            "FAKE_AGENTS_STDOUT\n",
        ),
        (
            "model-exit",
            &["cli", "model", "list"][..],
            "models",
            "FAKE_MODELS_STDOUT\n",
        ),
    ] {
        let fixture = FakeAgyFixture::new(label);
        let output = fixture.run(cmd_args, "1.5.31", 42);
        assert_eq!(output.status.code(), Some(42));
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected_stdout);
        assert_eq!(
            fixture.log_lines(),
            vec![
                "argc=1|--version".to_owned(),
                format!("argc=1|{expected_agy_arg}")
            ]
        );
    }
}

#[test]
fn extra_arguments_and_legacy_paths_are_rejected_without_invoking_agy() {
    for legacy in [&["agent", "list"][..], &["model", "list"][..]] {
        let fixture = FakeAgyFixture::new("reject-legacy");
        let output = fixture.run(legacy, "1.5.31", 0);
        assert!(
            !output.status.success(),
            "expected legacy path rejection for {legacy:?}"
        );
        assert!(output.stdout.is_empty());
        assert!(
            fixture.log_lines().is_empty(),
            "agy must not be invoked for legacy path {legacy:?}"
        );
        assert!(fixture.trace_records().is_empty());
    }
    for base in [["cli", "agent", "list"], ["cli", "model", "list"]] {
        for extra in [
            &["--json"][..],
            &["--all"][..],
            &["extra"][..],
            &["--", "extra"][..],
        ] {
            let fixture = FakeAgyFixture::new("reject-args");
            let mut argv = base.to_vec();
            argv.extend_from_slice(extra);
            let output = fixture.run(&argv, "1.5.31", 0);
            assert!(
                !output.status.success(),
                "expected rejection for {argv:?}, stdout={}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(output.stdout.is_empty());
            assert!(
                fixture.log_lines().is_empty(),
                "agy must not be invoked for rejected args {argv:?}"
            );
            assert!(fixture.trace_records().is_empty());
        }
    }
}

#[test]
fn help_prints_usage_without_invoking_agy() {
    for (args, expected_snippet) in [
        (&["--help"][..], "cli agent list"),
        (&["--help"][..], "cli model list"),
        (&["cli", "--help"][..], "cli agent list"),
        (&["cli", "--help"][..], "cli model list"),
        (&["cli", "agent", "list", "--help"][..], "List available agents"),
        (&["cli", "model", "list", "--help"][..], "List available models"),
    ] {
        let fixture = FakeAgyFixture::new("help");
        let output = fixture.run(args, "1.5.31", 0);
        assert!(
            output.status.success(),
            "help failed for {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains(expected_snippet),
            "expected {expected_snippet:?} in help output for {args:?}, got:\n{stdout}"
        );
        assert!(
            fixture.log_lines().is_empty(),
            "help must not invoke agy for {args:?}"
        );
    }
}

#[test]
fn version_mismatch_fails_closed_before_handoff() {
    for (label, cmd_args, expected_cap) in [
        (
            "agent-mismatch",
            &["cli", "agent", "list"][..],
            "extensions.agent.list",
        ),
        (
            "model-mismatch",
            &["cli", "model", "list"][..],
            "models.list",
        ),
    ] {
        let fixture = FakeAgyFixture::new(label);
        let output = fixture.run(cmd_args, "0.0.0", 0);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert_eq!(fixture.log_lines(), vec!["argc=1|--version"]);

        let trace = fixture.trace_records();
        assert_eq!(trace.len(), 1);
        assert_eq!(trace[0]["capability"], expected_cap);
        assert_eq!(trace[0]["outcome"], "unknown");
    }
}

#[test]
fn capabilities_reports_implemented_unverified_readonly_handoff_contracts() {
    let matching = FakeAgyFixture::new("caps-match");
    let out = matching.run(&["capabilities"], "1.5.31", 0);
    assert!(
        out.status.success(),
        "capabilities failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse capabilities json");
    let result = &body["result"];
    assert_eq!(result["version_match"], true);
    assert_eq!(result["commands"]["cli agent list"], "extensions.agent.list");
    assert_eq!(result["commands"]["cli model list"], "models.list");

    for (cap_id, path) in [
        ("extensions.agent.list", "cli agent list"),
        ("models.list", "cli model list"),
    ] {
        let entry = &result["reference"][cap_id];
        assert_eq!(entry["implemented"], true, "{cap_id} implemented");
        assert_eq!(
            entry["verified"], false,
            "{cap_id} must not claim live verification"
        );
        assert_eq!(entry["available"], true, "{cap_id} available on 1.5.31");
        assert_eq!(entry["command"], path);
        assert_eq!(entry["contract"]["command"], path);
        assert_eq!(entry["contract"]["effect"], "read");
        assert_eq!(entry["contract"]["output"]["mode"], "handoff");
        assert_eq!(
            entry["contract"]["inputs"].as_array().map(Vec::len),
            Some(0)
        );

        let route = &entry["implementation"];
        assert!(route.is_object());
        assert_eq!(route["id"], "cli");
        assert_eq!(route["verified"], false);
        assert!(route["test"].is_null());
        assert!(route["tested_version"].is_null());
        assert!(route["scope"].is_null());
    }

    let mismatch = FakeAgyFixture::new("caps-mismatch");
    let out = mismatch.run(&["capabilities"], "0.0.0", 0);
    assert!(out.status.success());
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse mismatch capabilities");
    let result = &body["result"];
    assert_eq!(result["version_match"], false);
    for cap_id in ["extensions.agent.list", "models.list"] {
        let entry = &result["reference"][cap_id];
        assert_eq!(entry["implemented"], true);
        assert_eq!(entry["verified"], false);
        assert_eq!(entry["available"], false);
    }
}
