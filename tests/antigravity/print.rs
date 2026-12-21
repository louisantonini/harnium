//! Fake-argv integration tests for `harnctl antigravity cli print`.
//!
//! Verification scope: exercises the compiled `harnctl` CLI against a disposable fake `agy`
//! executable in an isolated temp directory with `PATH` restricted to that directory.
//! Never invokes real `agy`/`antigravity`, never accesses user data, accounts, or networks.

use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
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

fn install_fake_agy(dir: &Path, version: &str, exit_code: i32) -> PathBuf {
    let log_path = dir.join("invocations.jsonl");
    let script = format!(
        r#"#!/usr/bin/python3
import json, sys
argv = sys.argv[1:]
if argv == ["--version"]:
    print({version:?})
    sys.exit(0)
with open({log:?}, "a", encoding="utf-8") as fh:
    fh.write(json.dumps(argv) + "\n")
print(json.dumps({{"argv": argv}}))
sys.exit({exit_code})
"#,
        version = version,
        log = log_path.to_string_lossy(),
        exit_code = exit_code,
    );
    let agy = dir.join("agy");
    fs::write(&agy, script).expect("write fake agy");
    fs::set_permissions(&agy, fs::Permissions::from_mode(0o700)).expect("chmod fake agy");
    log_path
}

fn run_harnctl(home: &Path, trace: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.env_clear()
        .env("PATH", home)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("XDG_CACHE_HOME", home)
        .env("BROWSER", "/usr/bin/false")
        .current_dir(home)
        .arg("antigravity")
        .arg(format!("--trace={}", trace.display()))
        .args(args);
    cmd.output().expect("spawn harnctl")
}

#[test]
fn print_handoff_forwards_typed_argv_and_records_trace() {
    let tmp = TempDir::new("ag-print-ok");
    let log = install_fake_agy(tmp.path(), "1.5.31", 0);
    let trace = tmp.path().join("trace.jsonl");
    fs::write(&trace, "").expect("touch trace");

    let out = run_harnctl(
        tmp.path(),
        &trace,
        &["cli", "print", "--text", "hello world"],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse fake agy stdout");
    assert_eq!(body["argv"], serde_json::json!(["--print=hello world"]));

    for fmt in ["text", "json", "stream-json"] {
        let out = run_harnctl(
            tmp.path(),
            &trace,
            &[
                "cli",
                "print",
                "--text",
                "check format",
                "--output-format",
                fmt,
            ],
        );
        assert!(out.status.success());
        let body: Value = serde_json::from_slice(&out.stdout).expect("parse stdout");
        assert_eq!(
            body["argv"],
            serde_json::json!(["--print=check format", format!("--output-format={fmt}")])
        );
    }

    let out = run_harnctl(
        tmp.path(),
        &trace,
        &[
            "cli",
            "print",
            "--text=- leading dash",
            "--output-format",
            "stream-json",
            "--timeout",
            "1m30s",
        ],
    );
    assert!(out.status.success());
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse stdout");
    assert_eq!(
        body["argv"],
        serde_json::json!([
            "--print=- leading dash",
            "--output-format=stream-json",
            "--print-timeout=1m30s",
        ])
    );

    let out = run_harnctl(
        tmp.path(),
        &trace,
        &["cli", "print", "--text", "timeout only", "--timeout", "45s"],
    );
    assert!(out.status.success());
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse stdout");
    assert_eq!(
        body["argv"],
        serde_json::json!(["--print=timeout only", "--print-timeout=45s"])
    );

    let trace_lines: Vec<Value> = fs::read_to_string(&trace)
        .expect("read trace")
        .lines()
        .map(|l| serde_json::from_str(l).expect("parse trace json"))
        .collect();
    assert_eq!(trace_lines.len(), 6);
    for rec in &trace_lines {
        assert_eq!(rec["harness"], "antigravity");
        assert_eq!(rec["binding"], "launch.print");
        assert_eq!(rec["implementation"], "cli");
        assert_eq!(rec["outcome"], "handoff_requested");
    }
    assert_eq!(trace_lines[0]["controls"], serde_json::json!([]));
    for rec in &trace_lines[1..=3] {
        assert_eq!(
            rec["controls"],
            serde_json::json!(["launch.print.output-format"])
        );
    }
    assert_eq!(
        trace_lines[4]["controls"],
        serde_json::json!(["launch.print.output-format", "launch.print.timeout"])
    );
    assert_eq!(
        trace_lines[5]["controls"],
        serde_json::json!(["launch.print.timeout"])
    );

    let logged = fs::read_to_string(&log).expect("read invocation log");
    assert_eq!(logged.lines().count(), 6);
}

#[test]
fn print_preserves_nonzero_exit_status_from_child() {
    let tmp = TempDir::new("ag-print-exit");
    let _log = install_fake_agy(tmp.path(), "1.5.31", 7);
    let trace = tmp.path().join("trace.jsonl");
    fs::write(&trace, "").expect("touch trace");

    let out = run_harnctl(
        tmp.path(),
        &trace,
        &["cli", "print", "--text", "fail please", "--timeout", "30s"],
    );
    assert_eq!(out.status.code(), Some(7));
    let body: Value = serde_json::from_slice(&out.stdout).expect("parse stdout");
    assert_eq!(
        body["argv"],
        serde_json::json!(["--print=fail please", "--print-timeout=30s"])
    );
}

#[test]
fn print_rejects_invalid_inputs_raw_flags_and_version_mismatch() {
    let tmp = TempDir::new("ag-print-reject");
    let log = install_fake_agy(tmp.path(), "1.5.31", 0);
    let trace = tmp.path().join("trace.jsonl");
    fs::write(&trace, "").expect("touch trace");

    let rejected_cases: &[&[&str]] = &[
        &["print", "--text", "hi"],
        &["cli", "print"],
        &["cli", "print", "--text", ""],
        &["cli", "print", "--text", "   "],
        &["cli", "print", "--text", "hi", "--output-format", "xml"],
        &["cli", "print", "--text", "hi", "--timeout", "0s"],
        &["cli", "print", "--text", "hi", "--timeout", "-5s"],
        &["cli", "print", "--text", "hi", "--timeout", "30"],
        &["cli", "print", "--text", "hi", "--timeout", "30d"],
        &["cli", "print", "--text", "hi", "--", "--model=gemini"],
        &["cli", "print", "--text", "hi", "--model", "gemini"],
        &["cli", "print", "--text", "hi", "--print", "other"],
        &["cli", "print", "--text", "hi", "extra-positional"],
    ];

    for case in rejected_cases {
        let out = run_harnctl(tmp.path(), &trace, case);
        assert!(
            !out.status.success(),
            "expected failure for args {case:?}, got stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
    assert!(
        !log.exists(),
        "fake agy must not be invoked on rejected inputs"
    );

    // Version mismatch guard
    let bad_ver = TempDir::new("ag-print-badver");
    let bad_log = install_fake_agy(bad_ver.path(), "0.0.0", 0);
    let bad_trace = bad_ver.path().join("trace.jsonl");
    fs::write(&bad_trace, "").expect("touch trace");

    let out = run_harnctl(
        bad_ver.path(),
        &bad_trace,
        &["cli", "print", "--text", "hello"],
    );
    assert!(!out.status.success());
    assert!(
        !bad_log.exists(),
        "fake agy must not be invoked on version mismatch"
    );
}

#[test]
fn bindings_reports_print_contract() {
    let tmp = TempDir::new("ag-print-caps");
    let _log = install_fake_agy(tmp.path(), "1.5.31", 0);
    let trace = tmp.path().join("trace.jsonl");
    fs::write(&trace, "").expect("touch trace");

    let out = run_harnctl(tmp.path(), &trace, &["bindings"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse bindings json");
    let result = &payload["result"];
    assert_eq!(result["commands"]["cli print"], "launch.print");
    assert!(
        result["interfaces"]["cli"]
            .get("launch.print.slash-commands")
            .is_none()
    );

    assert!(
        result["interfaces"]["cli"]
            .get("launch.print.prompt")
            .is_none()
    );

    for (member, param) in [
        ("launch.print.output-format", "output-format"),
        ("launch.print.timeout", "timeout"),
    ] {
        let ctrl = &result["interfaces"]["cli"][member];
        assert_eq!(ctrl["namespace"], "cli");
        assert_eq!(ctrl["native_member"], member);
        assert_eq!(ctrl["command"], "cli print");
        assert_eq!(ctrl["parameter"], param);
        assert_eq!(ctrl["implemented"], true);
        assert_eq!(ctrl["available"], true);
        assert_eq!(ctrl["implementation"]["id"], "cli");
        assert!(ctrl["contract"].is_null());
    }

    let entry = &result["interfaces"]["cli"]["launch.print"];
    assert_eq!(entry["namespace"], "cli");
    assert_eq!(entry["implemented"], true);
    assert_eq!(entry["available"], true);
    assert_eq!(entry["command"], "cli print");
    assert_eq!(entry["implementation"]["id"], "cli");
    assert!(entry.get("verified").is_none());
    assert!(entry["implementation"].get("test").is_none());
    assert!(entry["implementation"].get("tested_version").is_none());
    assert!(entry["implementation"].get("scope").is_none());

    let inputs = entry["contract"]["inputs"]
        .as_array()
        .expect("contract inputs");
    let names: Vec<_> = inputs.iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["text", "output-format", "timeout"]);
    assert_eq!(inputs[0]["required"], true);
    assert_eq!(
        inputs[1]["choices"],
        serde_json::json!(["text", "json", "stream-json"])
    );
    assert!(inputs.iter().all(|i| i["after_separator"] == false));
}
