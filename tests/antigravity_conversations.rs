//! Fake-argv CLI tests for Antigravity `session.conversations.list` (`cli conversations list`).
//!
//! Verification scope: synthetic fake `agy` executable on an isolated disposable `PATH` only.
//! Never invokes real `agy` or `antigravity`, never accesses host user configuration, accounts,
//! or real saved sessions, performs no mutation, and makes no external network calls.

use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

struct FakeAgyEnv {
    dir: PathBuf,
    log: PathBuf,
    trace: PathBuf,
}

impl FakeAgyEnv {
    fn new(name: &str, script_body: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-ag-conv-{name}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let log = dir.join("argv.log");
        let trace = dir.join("trace.jsonl");
        fs::write(&trace, "").unwrap();

        let fake_agy = dir.join("agy");
        let script = format!("#!/bin/sh\n{script_body}\n");
        fs::write(&fake_agy, script).unwrap();
        let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&fake_agy, perms).unwrap();

        Self { dir, log, trace }
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_harnctl"));
        cmd.env_clear()
            .env("PATH", &self.dir)
            .env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", &self.dir)
            .env("XDG_CACHE_HOME", &self.dir)
            .env("BROWSER", "/usr/bin/false")
            .env("AGY_LOG", &self.log)
            .current_dir(&self.dir)
            .arg("antigravity")
            .arg(format!("--trace={}", self.trace.display()))
            .args(args);
        cmd.output().unwrap()
    }

    fn logged_calls(&self) -> Vec<String> {
        match fs::read_to_string(&self.log) {
            Ok(content) => content.lines().map(str::to_owned).collect(),
            Err(_) => Vec::new(),
        }
    }

    fn trace_records(&self) -> Vec<Value> {
        fs::read_to_string(&self.trace)
            .unwrap()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for FakeAgyEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

const STANDARD_FAKE_AGY: &str = r#"
printf '%s\n' "$*" >> "$AGY_LOG"
if [ "$#" -eq 1 ] && [ "$1" = "--version" ]; then
    printf '1.5.31\n'
    exit 0
fi
if [ "$#" -eq 4 ] && [ "$1" = "conversations" ] && [ "$2" = "list" ] && [ "$3" = "--limit" ]; then
    printf 'ID\tSIZE\tTITLE\n'
    printf 'conv-alpha\t12 KB\tAlpha task (limit=%s)\n' "$4"
    printf 'conv-beta\t4 KB\tBeta task\n'
    exit 0
fi
printf 'unexpected fake agy invocation: %s\n' "$*" >&2
exit 64
"#;

#[test]
fn default_limit_is_20_and_reports_native_account_wide_output() {
    let env = FakeAgyEnv::new("default", STANDARD_FAKE_AGY);
    let output = env.run(&["cli", "conversations", "list"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(payload["meta"]["harness"], "antigravity");
    assert_eq!(payload["meta"]["binding"], "session.conversations.list");
    assert_eq!(payload["meta"]["implementation"], "cli");
    assert_eq!(payload["meta"]["outcome"], "observed");

    let result = &payload["result"];
    assert_eq!(result["scope"], "account_wide");
    assert_eq!(result["project_scoped"], false);
    assert_eq!(result["source"], "native_cli");
    assert_eq!(result["limit"], 20);
    assert_eq!(result["all"], false);
    assert!(result["output"].as_str().unwrap().contains("limit=20"));
    assert_eq!(result["lines"].as_array().unwrap().len(), 3);

    assert_eq!(
        env.logged_calls(),
        vec!["--version", "conversations list --limit 20"]
    );

    let traces = env.trace_records();
    assert_eq!(traces.len(), 1);
    assert_eq!(traces[0]["binding"], "session.conversations.list");
    assert_eq!(traces[0]["implementation"], "cli");
    assert_eq!(traces[0]["outcome"], "observed");
}

#[test]
fn explicit_limit_zero_requests_all_and_positive_limit_passes_exact_argv() {
    let env_all = FakeAgyEnv::new("all", STANDARD_FAKE_AGY);
    let out_all = env_all.run(&["cli", "conversations", "list", "--limit", "0"]);
    assert!(
        out_all.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_all.stderr)
    );
    let payload_all: Value = serde_json::from_slice(&out_all.stdout).unwrap();
    assert_eq!(payload_all["result"]["limit"], 0);
    assert_eq!(payload_all["result"]["all"], true);
    assert_eq!(payload_all["result"]["scope"], "account_wide");
    assert_eq!(payload_all["result"]["project_scoped"], false);
    assert!(
        payload_all["result"]["output"]
            .as_str()
            .unwrap()
            .contains("limit=0")
    );
    assert_eq!(
        env_all.logged_calls(),
        vec!["--version", "conversations list --limit 0"]
    );

    let env_five = FakeAgyEnv::new("five", STANDARD_FAKE_AGY);
    let out_five = env_five.run(&["cli", "conversations", "list", "--limit=5"]);
    assert!(
        out_five.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_five.stderr)
    );
    let payload_five: Value = serde_json::from_slice(&out_five.stdout).unwrap();
    assert_eq!(payload_five["result"]["limit"], 5);
    assert_eq!(payload_five["result"]["all"], false);
    assert_eq!(
        env_five.logged_calls(),
        vec!["--version", "conversations list --limit 5"]
    );
}

#[test]
fn empty_stdout_succeeds_with_empty_lines() {
    let env = FakeAgyEnv::new(
        "empty",
        r#"
printf '%s\n' "$*" >> "$AGY_LOG"
if [ "$1" = "--version" ]; then
    printf '1.5.31\n'
    exit 0
fi
if [ "$1" = "conversations" ] && [ "$2" = "list" ] && [ "$3" = "--limit" ]; then
    exit 0
fi
exit 64
"#,
    );
    let output = env.run(&["cli", "conversations", "list", "--limit", "10"]);
    assert!(output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(payload["result"]["scope"], "account_wide");
    assert_eq!(payload["result"]["project_scoped"], false);
    assert_eq!(payload["result"]["limit"], 10);
    assert_eq!(payload["result"]["all"], false);
    assert_eq!(payload["result"]["output"], "");
    assert_eq!(payload["result"]["lines"].as_array().unwrap().len(), 0);
}

#[test]
fn invalid_limits_and_project_flag_are_rejected_without_invoking_conversations_list() {
    let env = FakeAgyEnv::new("reject", STANDARD_FAKE_AGY);
    let project_arg = env.path().to_string_lossy().into_owned();
    let bad_invocations: Vec<Vec<&str>> = vec![
        vec!["conversations", "list"],
        vec!["cli", "conversations", "list", "--limit=-1"],
        vec!["cli", "conversations", "list", "--limit", ""],
        vec!["cli", "conversations", "list", "--limit", "abc"],
        vec!["cli", "conversations", "list", "--limit", "+5"],
        vec!["cli", "conversations", "list", "--limit", " 10"],
        vec!["cli", "conversations", "list", "--limit", "4294967296"],
        vec!["cli", "conversations", "list", "--limit", "5", "--limit", "10"],
        vec![
            "cli",
            "conversations",
            "list",
            "--project",
            project_arg.as_str(),
        ],
    ];
    for args in bad_invocations {
        let output = env.run(&args);
        assert!(
            !output.status.success(),
            "expected failure for args {args:?}"
        );
        assert!(
            output.stdout.is_empty(),
            "expected empty stdout for failed args {args:?}"
        );
        assert!(
            !output.stderr.is_empty(),
            "expected diagnostic stderr for failed args {args:?}"
        );
    }
    assert!(
        env.logged_calls()
            .iter()
            .all(|line| !line.starts_with("conversations")),
        "invalid inputs must never invoke agy conversations list: {:?}",
        env.logged_calls()
    );
}

#[test]
fn bindings_distinguishes_native_account_wide_list_from_acp_project_list() {
    let env = FakeAgyEnv::new("caps", STANDARD_FAKE_AGY);
    let output = env.run(&["bindings"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    let result = &payload["result"];

    assert_eq!(result["version_match"], true);
    assert_eq!(
        result["commands"]["cli conversations list"],
        "session.conversations.list"
    );
    assert_eq!(result["commands"]["acp session list"], "acp.session.list");

    let conv = &result["interfaces"]["cli"]["session.conversations.list"];
    assert_eq!(conv["implemented"], true);
    assert!(conv.get("verified").is_none());
    assert!(conv["available"].is_null());
    assert_eq!(conv["implementation"]["mechanism"], "command");
    assert_eq!(conv["contract"]["effect"], "read");
    assert_eq!(conv["contract"]["command"], "cli conversations list");
    assert_eq!(
        conv["implementation"]["reason"],
        "requires runtime access"
    );
    assert!(conv["implementation"].get("test").is_none());
    assert!(conv["implementation"].get("tested_version").is_none());

    let conv_inputs = conv["contract"]["inputs"].as_array().unwrap();
    assert!(
        conv_inputs
            .iter()
            .any(|i| i["name"] == "limit" && i["required"] == false)
    );
    assert!(!conv_inputs.iter().any(|i| i["name"] == "project"));

    let acp_list = &result["interfaces"]["acp"]["acp.session.list"];
    let acp_inputs = acp_list["contract"]["inputs"].as_array().unwrap();
    assert!(
        acp_inputs
            .iter()
            .any(|i| i["name"] == "project" && i["required"] == true)
    );
}

#[test]
fn version_mismatch_blocks_conversations_list_invocation() {
    let env = FakeAgyEnv::new(
        "version-mismatch",
        r#"
printf '%s\n' "$*" >> "$AGY_LOG"
if [ "$1" = "--version" ]; then
    printf '0.0.0\n'
    exit 0
fi
exit 99
"#,
    );
    let output = env.run(&["cli", "conversations", "list"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("1.5.31"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(env.logged_calls(), vec!["--version"]);
}

#[test]
fn child_failure_and_non_utf8_stdout_report_unknown_outcome_without_stdout() {
    let env_fail = FakeAgyEnv::new(
        "child-fail",
        r#"
printf '%s\n' "$*" >> "$AGY_LOG"
if [ "$1" = "--version" ]; then
    printf '1.5.31\n'
    exit 0
fi
printf 'not authenticated\n' >&2
exit 1
"#,
    );
    let out_fail = env_fail.run(&["cli", "conversations", "list"]);
    assert!(!out_fail.status.success());
    assert!(out_fail.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&out_fail.stderr).contains("not authenticated"),
        "stderr: {}",
        String::from_utf8_lossy(&out_fail.stderr)
    );
    let traces = env_fail.trace_records();
    assert_eq!(traces.len(), 1);
    assert_eq!(traces[0]["outcome"], "unknown");

    let env_utf8 = FakeAgyEnv::new(
        "bad-utf8",
        r#"
printf '%s\n' "$*" >> "$AGY_LOG"
if [ "$1" = "--version" ]; then
    printf '1.5.31\n'
    exit 0
fi
printf '\377\376'
exit 0
"#,
    );
    let out_utf8 = env_utf8.run(&["cli", "conversations", "list"]);
    assert!(!out_utf8.status.success());
    assert!(out_utf8.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&out_utf8.stderr).contains("non-UTF-8"),
        "stderr: {}",
        String::from_utf8_lossy(&out_utf8.stderr)
    );
}

#[test]
fn help_describes_limit_and_account_wide_scope_without_calling_agy() {
    let env = FakeAgyEnv::new("help", STANDARD_FAKE_AGY);
    let output = env.run(&["cli", "conversations", "list", "--help"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("--limit"), "help: {stdout}");
    assert!(stdout.contains("account-wide"), "help: {stdout}");
    assert!(env.logged_calls().is_empty());
}
