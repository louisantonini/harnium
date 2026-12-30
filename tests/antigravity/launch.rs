//! Dedicated fake-binary tests for Antigravity launch controls in
//! `src/harnesses/antigravity/bindings/launch.rs`:
//! - Typed `--effort none|low|medium|high|xhigh|max` and `--sandbox` launch controls
//! - Parameter-level coverage registration for `launch.model`, `launch.effort`, `session.resume`,
//!   and `launch.sandbox`
//! - Trace receipt `controls` annotation for exercised launch parameters
//! - Validation and duplicate/conflicting native passthrough rejection
//!
//! Verification scope: disposable temp directory with a fake `agy` script on a restricted `PATH`
//! and cleared environment. Never invokes real `agy`/`antigravity`, never accesses user data,
//! accounts, or external networks.

use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_harnctl");
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    dir: PathBuf,
    argv_log: PathBuf,
    trace_file: PathBuf,
}

impl Fixture {
    fn new(version: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("harnctl-ag-launch-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");

        let argv_log = dir.join("argv.jsonl");
        let trace_file = dir.join("trace.jsonl");
        fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&trace_file)
            .expect("create trace file");

        let fake_agy = dir.join("agy");
        let script = format!(
            "#!/usr/bin/python3\nimport json, sys\nargs = sys.argv[1:]\nif args == ['--version']:\n    print({version:?})\n    sys.exit(0)\nwith open({log_path:?}, 'a', encoding='utf-8') as f:\n    f.write(json.dumps(args) + '\\n')\nprint(json.dumps(args))\n",
            version = version,
            log_path = argv_log.to_str().expect("utf8 path"),
        );
        fs::write(&fake_agy, script).expect("write fake agy");
        fs::set_permissions(&fake_agy, fs::Permissions::from_mode(0o700)).expect("chmod fake agy");

        Self {
            dir,
            argv_log,
            trace_file,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        let path = format!("{}:/usr/bin:/bin", self.dir.display());
        Command::new(BIN)
            .env_clear()
            .env("PATH", path)
            .env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", &self.dir)
            .env("XDG_CACHE_HOME", &self.dir)
            .current_dir(&self.dir)
            .args(args)
            .output()
            .expect("run harnctl")
    }

    fn run_traced(&self, args: &[&str]) -> Output {
        let trace_flag = format!("--trace={}", self.trace_file.display());
        let mut full = vec!["antigravity", trace_flag.as_str()];
        full.extend_from_slice(args);
        self.run(&full)
    }

    fn read_argv_invocations(&self) -> Vec<Vec<String>> {
        let Ok(raw) = fs::read_to_string(&self.argv_log) else {
            return Vec::new();
        };
        raw.lines()
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str(line).expect("parse argv line"))
            .collect()
    }

    fn read_trace(&self) -> Vec<Value> {
        let raw = fs::read_to_string(&self.trace_file).expect("read trace");
        raw.lines()
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str(line).expect("parse trace line"))
            .collect()
    }

    fn clear_logs(&self) {
        let _ = fs::remove_file(&self.argv_log);
        fs::write(&self.trace_file, "").expect("clear trace");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn assert_launch_argv(fx: &Fixture, launch_args: &[&str], expected_argv: &[&str]) -> Value {
    fx.clear_logs();
    let mut args = vec!["cli", "launch"];
    args.extend_from_slice(launch_args);
    let out = fx.run_traced(&args);
    assert!(
        out.status.success(),
        "expected success for {:?}, stderr: {}",
        launch_args,
        stderr_str(&out)
    );
    let invocations = fx.read_argv_invocations();
    assert_eq!(
        invocations,
        vec![
            expected_argv
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<Vec<_>>()
        ],
        "argv mismatch for {:?}",
        launch_args
    );
    let traces = fx.read_trace();
    assert_eq!(traces.len(), 1, "expected one trace record");
    traces.into_iter().next().unwrap()
}


#[test]
fn revision_mismatch_rejects_acp_and_launch() {
    let fx = Fixture::new("0.0.0");
    let project = fx.dir.to_str().unwrap();
    let acp = fx.run(&[
        "antigravity",
        "acp",
        "session",
        "list",
        "--project",
        project,
    ]);
    assert!(!acp.status.success());

    let denied = fx.run(&[
        "antigravity",
        "cli",
        "launch",
        "--effort",
        "high",
        "--sandbox",
    ]);
    assert!(!denied.status.success());
    assert!(
        fx.read_argv_invocations().is_empty(),
        "fake agy must not be launched on version mismatch"
    );
}

#[test]
fn launch_help_exposes_parameter_control_descriptions() {
    let fx = Fixture::new("1.5.31");
    let out = fx.run(&["antigravity", "cli", "launch", "--help"]);
    assert!(out.status.success(), "stderr: {}", stderr_str(&out));
    let help = stdout_str(&out);
    assert!(help.contains("--effort <LEVEL>"), "help:\n{help}");
    assert!(help.contains("reasoning effort"), "help:\n{help}");
    assert!(help.contains("--sandbox"), "help:\n{help}");
    assert!(
        help.contains("sandbox with terminal restrictions"),
        "help:\n{help}"
    );
    assert!(help.contains("--model <MODEL>"), "help:\n{help}");
    assert!(help.contains("--resume <ID>"), "help:\n{help}");
    assert!(!help.contains("--remote-control"), "help:\n{help}");
}

#[test]
fn launch_forwards_all_effort_levels_sandbox_model_resume_and_records_trace_controls() {
    let fx = Fixture::new("1.5.31");

    let bare = assert_launch_argv(&fx, &[], &[]);
    assert_eq!(bare["binding"], "launch.interactive");
    assert_eq!(bare["outcome"], "handoff_requested");
    assert_eq!(bare["controls"], serde_json::json!([]));

    for level in ["none", "low", "medium", "high", "xhigh", "max"] {
        let expected_flag = format!("--effort={level}");
        let trace = assert_launch_argv(&fx, &["--effort", level], &[expected_flag.as_str()]);
        assert_eq!(trace["controls"], serde_json::json!(["launch.effort"]));
    }

    for mode in ["auto", "plan", "accept-edits"] {
        let expected_flag = format!("--mode={mode}");
        let trace = assert_launch_argv(&fx, &["--mode", mode], &[expected_flag.as_str()]);
        assert_eq!(trace["controls"], serde_json::json!(["launch.mode"]));
    }

    let sandbox_trace = assert_launch_argv(&fx, &["--sandbox"], &["--sandbox"]);
    assert_eq!(
        sandbox_trace["controls"],
        serde_json::json!(["launch.sandbox"])
    );

    let model_trace = assert_launch_argv(
        &fx,
        &["--model", "gemini-2.5-pro"],
        &["--model=gemini-2.5-pro"],
    );
    assert_eq!(model_trace["controls"], serde_json::json!(["launch.model"]));

    let resume_trace = assert_launch_argv(&fx, &["--resume", "sess-42"], &["--resume=sess-42"]);
    assert_eq!(
        resume_trace["controls"],
        serde_json::json!(["session.resume"])
    );

    let combined = assert_launch_argv(
        &fx,
        &[
            "--model",
            "gemini-2.5-pro",
            "--resume",
            "sess-42",
            "--mode",
            "plan",
            "--effort",
            "xhigh",
            "--sandbox",
            "--log-file",
            "/tmp/agy fixture.log",
        ],
        &[
            "--model=gemini-2.5-pro",
            "--resume=sess-42",
            "--mode=plan",
            "--effort=xhigh",
            "--log-file=/tmp/agy fixture.log",
            "--sandbox",
        ],
    );
    assert_eq!(
        combined["controls"],
        serde_json::json!([
            "launch.model",
            "launch.mode",
            "launch.effort",
            "launch.sandbox",
            "launch.log-file",
            "session.resume"
        ])
    );
}

#[test]
fn launch_rejects_invalid_duplicate_and_conflicting_controls_without_invoking_agy() {
    let fx = Fixture::new("1.5.31");

    let cases: &[&[&str]] = &[
        // Legacy unprefixed path
        &["launch"],
        &["session", "list", "--project", "."],
        &["instance", "list", "--project", "."],
        &["acp", "session", "list", "--project", "absent"],
        // Invalid --effort values
        &["cli", "launch", "--effort", "ultra"],
        &["cli", "launch", "--effort", "HIGH"],
        &["cli", "launch", "--effort", ""],
        &["cli", "launch", "--effort", "-high"],
        // Invalid --mode values
        &["cli", "launch", "--mode", "manual"],
        &["cli", "launch", "--mode", "PLAN"],
        &["cli", "launch", "--mode", ""],
        &["cli", "launch", "--mode", "-plan"],
        &["cli", "launch", "--mode", "auto", "--mode", "plan"],
        // Duplicate typed controls
        &["cli", "launch", "--effort", "low", "--effort", "high"],
        &["cli", "launch", "--sandbox", "--sandbox"],
        &["cli", "launch", "--log-file", ""],
        // Removed --remote-control flag and native passthrough
        &["cli", "launch", "--remote-control"],
        &["cli", "launch", "--remote-control=true"],
        &["cli", "launch", "--", "--remote-control"],
        &["cli", "launch", "--", "--remote-control=true"],
        &["cli", "launch", "--", "--log-file=other"],
        &["cli", "launch", "--model", "a", "--model", "b"],
        &["cli", "launch", "--resume", "a", "--resume", "b"],
        // Invalid --model / --resume values
        &["cli", "launch", "--model", ""],
        &["cli", "launch", "--model", "   "],
        &["cli", "launch", "--model", "-bad"],
        &["cli", "launch", "--model", "bad\nvalue"],
        &["cli", "launch", "--resume", ""],
        &["cli", "launch", "--resume", "   "],
        &["cli", "launch", "--resume", "-bad"],
        &["cli", "launch", "--resume", "bad\x07id"],
        // Conflicting / duplicate native passthrough
        &["cli", "launch", "--", "--effort=high"],
        &["cli", "launch", "--", "--effort"],
        &["cli", "launch", "--effort", "low", "--", "--effort=high"],
        &["cli", "launch", "--", "--sandbox"],
        &["cli", "launch", "--", "--sandbox=true"],
        &["cli", "launch", "--sandbox", "--", "--no-sandbox"],
        &["cli", "launch", "--", "--no-sandbox"],
        &["cli", "launch", "--", "--mode=auto"],
        &["cli", "launch", "--", "--model=foo"],
        &["cli", "launch", "--", "--resume=abc"],
        &["cli", "launch", "--", "--conversation=abc"],
        &["cli", "launch", "--", "-r"],
        &["cli", "launch", "--resume", "abc", "--continue"],
        &["cli", "launch", "--continue", "--continue"],
        &["cli", "launch", "--prompt-interactive", ""],
        &["cli", "launch", "--prompt-interactive", "   "],
        &["cli", "launch", "--project", ""],
        &["cli", "launch", "--project", "   "],
        &["cli", "launch", "--project", "-bad"],
        &["cli", "launch", "--project", "bad\nproj"],
        &["cli", "launch", "--", "--continue"],
        &["cli", "launch", "--", "-c"],
        &["cli", "launch", "--", "--prompt-interactive=hi"],
        &["cli", "launch", "--", "-i=hi"],
        &["cli", "launch", "--", "--project=foo"],
        &["cli", "launch", "--", "positional"],
    ];

    for case in cases {
        fx.clear_logs();
        let mut args = vec!["antigravity"];
        args.extend_from_slice(case);
        let out = fx.run(&args);
        assert!(
            !out.status.success(),
            "expected failure for {:?}, stdout: {}",
            case,
            stdout_str(&out)
        );
        assert!(
            fx.read_argv_invocations().is_empty(),
            "fake agy must not be invoked on rejected args {:?}",
            case
        );
        if case.contains(&"--") && case.last() != Some(&"positional") {
            assert!(
                stderr_str(&out).contains("typed launch controls"),
                "{case:?} {}",
                stderr_str(&out)
            );
        }
        assert!(Path::new(&fx.dir).exists());
    }
}

#[test]
fn launch_forwards_continue_prompt_interactive_and_project() {
    let fx = Fixture::new("1.5.31");
    assert_launch_argv(
        &fx,
        &[
            "--continue",
            "--project",
            "proj-123",
            "--prompt-interactive",
            "-check status\nline two",
        ],
        &[
            "--project=proj-123",
            "--continue",
            "--prompt-interactive=-check status\nline two",
        ],
    );
}

#[test]
fn bindings_help_and_invalid_paths_cover_all_interface_prefixes() {
    let fx = Fixture::new("1.5.31");

    for namespace in ["acp", "cli", "conversation", "hook-config", "hooks", "process", "extensions"] {
        let out = fx.run(&["antigravity", namespace, "--help"]);
        assert!(out.status.success(), "{}", stderr_str(&out));
    }

    for cmd_help in [
        &["cli", "acp", "--help"][..],
        &["cli", "launch", "--help"],
        &["acp", "turn", "start", "--help"],
        &["acp", "turn", "events", "--help"],
        &["hook-config", "create", "--help"],
        &["hooks", "subagent", "events", "--help"],
        &["conversation", "subagent", "list", "--help"],
        &["process", "instance", "list", "--help"],
    ] {
        let mut args = vec!["antigravity"];
        args.extend_from_slice(cmd_help);
        let out = fx.run(&args);
        assert!(
            out.status.success(),
            "{cmd_help:?} failed: {}",
            stderr_str(&out)
        );
    }

    for path in ["launch", "bindings-invalid", "acp"] {
        let out = fx.run(&["antigravity", path]);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(fx.read_argv_invocations().is_empty());
    }
}

#[test]
fn remote_status_rejects_unknown_output_and_preserves_native_status() {
    let fx = Fixture::new("1.5.31");
    let args = ["antigravity", "cli", "remote-control", "status"];
    let result = fx.run(&args);
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(stderr_str(&result).contains("missing AGY daemon status"));

    fs::write(
        fx.dir.join("agy"),
        r#"#!/bin/sh
case "$*" in
  --version) echo 1.5.31 ;;
  "remote-control status") echo "Daemon status: running"; echo "Instance name: fixture" ;;
  *) exit 42 ;;
esac
"#,
    )
    .unwrap();
    let result = fx.run(&args);
    assert!(result.status.success(), "{}", stderr_str(&result));
    let payload: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(payload["result"]["daemon_status"], "running");
    assert_eq!(
        payload["result"]["output"],
        "Daemon status: running\nInstance name: fixture\n"
    );
    assert_eq!(payload["meta"]["outcome"], "observed");
}

#[test]
fn cli_usage_preserves_raw_output_supports_all_bucket_states_and_rejects_malformed_or_failed_runs()
{
    let fx = Fixture::new("1.5.31");
    let raw_tsv = concat!(
        "Gemini Pro\t5-hour\t80%\t2026-12-21T03:00:00Z\n",
        "Gemini Flash\tWeekly\t100%\t\n",
        "Beta Bucket\t5-hour\tdisabled\t\n",
        "Unknown Bucket\tWeekly\tquota info unavailable\t\n",
        "Counted Bucket\tDaily\t5\t2026-12-21T00:00:00Z\n",
    );
    fs::write(
        fx.dir.join("agy"),
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  --version) echo 1.5.31 ;;\n  usage) printf %s '{}' ;;\n  *) exit 42 ;;\nesac\n",
            raw_tsv
        ),
    )
    .unwrap();

    let out = fx.run_traced(&["cli", "usage"]);
    assert!(out.status.success(), "{}", stderr_str(&out));
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["meta"]["binding"], "account.usage");
    assert_eq!(payload["meta"]["outcome"], "observed");
    assert_eq!(payload["result"]["output"], raw_tsv);
    assert_eq!(
        payload["result"]["limits"],
        serde_json::json!([
            {
                "group": "Gemini Pro",
                "window": "5-hour",
                "remaining": "80%",
                "remaining_percent": 80,
                "reset_at": "2026-12-21T03:00:00Z"
            },
            {
                "group": "Gemini Flash",
                "window": "Weekly",
                "remaining": "100%",
                "remaining_percent": 100,
                "reset_at": null
            },
            {
                "group": "Beta Bucket",
                "window": "5-hour",
                "remaining": "disabled",
                "remaining_percent": null,
                "reset_at": null
            },
            {
                "group": "Unknown Bucket",
                "window": "Weekly",
                "remaining": "quota info unavailable",
                "remaining_percent": null,
                "reset_at": null
            },
            {
                "group": "Counted Bucket",
                "window": "Daily",
                "remaining": "5",
                "remaining_percent": null,
                "reset_at": "2026-12-21T00:00:00Z"
            }
        ])
    );
    let traces = fx.read_trace();
    assert_eq!(traces.len(), 1);
    assert_eq!(traces[0]["binding"], "account.usage");
    assert_eq!(traces[0]["outcome"], "observed");

    // Empty stdout with exit 0 preserves empty limits and empty raw output.
    fx.clear_logs();
    fs::write(
        fx.dir.join("agy"),
        "#!/bin/sh\ncase \"$*\" in\n  --version) echo 1.5.31 ;;\n  usage) exit 0 ;;\n  *) exit 42 ;;\nesac\n",
    )
    .unwrap();
    let empty = fx.run_traced(&["cli", "usage"]);
    assert!(empty.status.success(), "{}", stderr_str(&empty));
    let empty_json: Value = serde_json::from_slice(&empty.stdout).unwrap();
    assert_eq!(
        empty_json["result"],
        serde_json::json!({"limits": [], "output": ""})
    );

    // Unexpected CLI flags fail without invoking agy usage.
    for bad_arg in ["--json", "--output-format"] {
        let bad = fx.run(&["antigravity", "cli", "usage", bad_arg]);
        assert!(!bad.status.success());
        assert!(bad.stdout.is_empty());
    }

    // Malformed rows and unauthenticated non-zero exits fail closed with unknown outcome.
    for script in [
        "#!/bin/sh\ncase \"$*\" in\n  --version) echo 1.5.31 ;;\n  usage) printf 'only_three\\tcols\\t80%%\\n' ;;\nesac\n",
        "#!/bin/sh\ncase \"$*\" in\n  --version) echo 1.5.31 ;;\n  usage) printf 'G\\tW\\t101%%\\t\\n' ;;\nesac\n",
        "#!/bin/sh\ncase \"$*\" in\n  --version) echo 1.5.31 ;;\n  usage) printf 'G\\tW\\t+5\\t\\n' ;;\nesac\n",
        "#!/bin/sh\ncase \"$*\" in\n  --version) echo 1.5.31 ;;\n  usage) printf 'G\\tW\\tbogus\\t\\n' ;;\nesac\n",
        "#!/bin/sh\ncase \"$*\" in\n  --version) echo 1.5.31 ;;\n  usage) echo 'Error: Please sign in to view account usage.' >&2; exit 1 ;;\nesac\n",
    ] {
        fx.clear_logs();
        fs::write(fx.dir.join("agy"), script).unwrap();
        let failed = fx.run_traced(&["cli", "usage"]);
        assert!(!failed.status.success());
        assert!(failed.stdout.is_empty());
        let traces = fx.read_trace();
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0]["binding"], "account.usage");
        assert_eq!(traces[0]["outcome"], "unknown");
    }

    // Version mismatch blocks cli usage before running agy usage.
    let bad_ver = Fixture::new("0.0.0");
    let denied = bad_ver.run(&["antigravity", "cli", "usage"]);
    assert!(!denied.status.success());
    assert!(denied.stdout.is_empty());
    assert!(bad_ver.read_argv_invocations().is_empty());
}
