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
fn bindings_report_registers_launch_parameter_controls() {
    let fx = Fixture::new("1.5.31");
    let out = fx.run(&["antigravity", "bindings"]);
    assert!(out.status.success(), "stderr: {}", stderr_str(&out));

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse bindings JSON");
    let caps = &payload["result"];
    assert_eq!(caps["version_match"], true);
    assert_eq!(caps["installed_version"], "1.5.31");
    assert_eq!(caps["commands"]["acp session list"], "acp.session.list");
    assert_eq!(caps["commands"]["cli acp"], "launch.acp");
    assert_eq!(
        caps["commands"]["process instance list"],
        "instance.terminal.list"
    );
    assert_eq!(caps["counts"].as_object().unwrap().len(), 4);
    for members in caps["interfaces"].as_object().unwrap().values() {
        for entry in members.as_object().unwrap().values() {
            assert_eq!(entry["implemented"], true);
        }
    }
    assert_eq!(caps["commands"]["cli launch"], "launch.interactive");

    assert!(
        caps["interfaces"]["cli"].get("launch.resume").is_none(),
        "launch.resume must not duplicate session.resume"
    );
    for (op_id, param) in [
        ("launch.model", "model"),
        ("launch.effort", "effort"),
        ("session.resume", "resume"),
        ("launch.sandbox", "sandbox"),
        ("launch.log-file", "log-file"),
        ("session.continue", "continue"),
        ("launch.prompt-interactive", "prompt-interactive"),
        ("session.project.select", "project"),
    ] {
        let entry = &caps["interfaces"]["cli"][op_id];
        assert_eq!(entry["namespace"], "cli", "{op_id} namespace");
        assert_eq!(entry["implemented"], true, "{op_id} implemented");
        assert!(entry.get("verified").is_none());
        assert_eq!(
            entry["available"], true,
            "{op_id} available on target version"
        );
        assert_eq!(entry["command"], "cli launch", "{op_id} command");
        assert_eq!(entry["parameter"], param, "{op_id} parameter");
        assert!(
            entry["contract"].is_null(),
            "{op_id} contract should be null"
        );
        let route = &entry["implementation"];
        assert!(route.is_object());
        assert_eq!(route["id"], "cli");
        assert!(route.get("verified").is_none());
        assert!(route.get("test").is_none());
        assert!(route.get("tested_version").is_none());
        assert!(route.get("scope").is_none());
    }

    assert!(
        caps["interfaces"]["cli"]
            .get("session.remote-control.session")
            .is_none(),
        "session.remote-control.session must not be registered"
    );
    assert_eq!(
        caps["commands"]["cli remote-control status"],
        "session.remote-control.status"
    );

    let inputs = caps["interfaces"]["cli"]["launch.interactive"]["contract"]["inputs"]
        .as_array()
        .expect("launch inputs");
    let find_input = |name: &str| {
        inputs
            .iter()
            .find(|item| item["name"] == name)
            .unwrap_or_else(|| panic!("missing launch input {name}"))
    };

    let effort = find_input("effort");
    assert_eq!(effort["type"], "string");
    assert_eq!(effort["long"], "effort");
    assert_eq!(
        effort["choices"],
        serde_json::json!(["none", "low", "medium", "high", "xhigh", "max"])
    );

    let mode = find_input("mode");
    assert_eq!(mode["type"], "string");
    assert_eq!(mode["long"], "mode");
    assert_eq!(
        mode["choices"],
        serde_json::json!(["auto", "plan", "accept-edits"])
    );

    let sandbox = find_input("sandbox");
    assert_eq!(sandbox["type"], "boolean");
    assert_eq!(sandbox["long"], "sandbox");
    assert_eq!(sandbox["choices"], serde_json::json!([]));

    let model = find_input("model");
    assert_eq!(model["type"], "string");
    assert_eq!(model["long"], "model");

    let resume = find_input("resume");
    assert_eq!(resume["type"], "string");
    assert_eq!(resume["long"], "resume");
    assert!(
        !inputs.iter().any(|item| item["name"] == "remote-control"),
        "remote-control must not be exposed on launch.interactive"
    );
}

#[test]
fn bindings_marks_parameter_controls_unavailable_on_version_mismatch() {
    let fx = Fixture::new("0.0.0");
    let out = fx.run(&["antigravity", "bindings"]);
    assert!(out.status.success(), "stderr: {}", stderr_str(&out));

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse bindings JSON");
    let caps = &payload["result"];
    assert_eq!(caps["version_match"], false);
    let matching = Fixture::new("1.5.31").run(&["antigravity", "bindings"]);
    let expected: Value = serde_json::from_slice(&matching.stdout).unwrap();
    assert_eq!(caps["counts"], expected["result"]["counts"]);
    assert_eq!(caps["interfaces"]["discovery"]["bindings"]["available"], true);
    assert_eq!(
        caps["interfaces"]["process"]["instance.terminal.list"]["available"],
        false
    );
    for op in ["launch.acp", "launch.interactive"] {
        assert_eq!(caps["interfaces"]["cli"][op]["available"], false);
    }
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
    assert_eq!(
        caps["counts"]["commands"],
        caps["commands"].as_object().unwrap().len()
    );
    assert_eq!(
        caps["counts"]["implemented"],
        caps["interfaces"]
            .as_object()
            .unwrap()
            .values()
            .map(|m| m.as_object().unwrap().len())
            .sum::<usize>()
    );

    for op_id in [
        "launch.model",
        "launch.effort",
        "session.resume",
        "launch.sandbox",
    ] {
        let entry = &caps["interfaces"]["cli"][op_id];
        assert_eq!(entry["implemented"], true);
        assert!(entry.get("verified").is_none());
        assert_eq!(entry["available"], false);
    }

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

    let caps_out = fx.run(&["antigravity", "bindings"]);
    assert!(
        caps_out.status.success(),
        "stderr: {}",
        stderr_str(&caps_out)
    );
    let caps = &serde_json::from_slice::<Value>(&caps_out.stdout).expect("bindings json")["result"];
    let commands = caps["commands"].as_object().expect("commands map");

    let root_help = fx.run(&["antigravity", "--help"]);
    assert!(
        root_help.status.success(),
        "stderr: {}",
        stderr_str(&root_help)
    );
    let root_text = stdout_str(&root_help);
    let mut group_children: std::collections::BTreeMap<Vec<&str>, std::collections::BTreeSet<&str>> =
        std::collections::BTreeMap::new();
    for (path, id) in commands {
        assert_eq!(
            caps["interfaces"][path.split_once(' ').map_or("discovery", |(ns, _)| ns)]
                [id.as_str().unwrap()]["command"],
            path.as_str()
        );
        let tokens: Vec<&str> = path.split_whitespace().collect();
        assert!(
            root_text.contains(tokens[0]),
            "root help missing group/command {}",
            tokens[0]
        );
        for depth in 1..tokens.len() {
            group_children
                .entry(tokens[..depth].to_vec())
                .or_default()
                .insert(tokens[depth]);
        }
    }
    for (namespace, members) in caps["interfaces"].as_object().unwrap() {
        if namespace == "discovery" {
            continue;
        }
        let out = fx.run(&["antigravity", namespace, "--help"]);
        assert!(out.status.success(), "{}", stderr_str(&out));
        let text = stdout_str(&out);
        for item in members.as_object().unwrap().values() {
            let Some(path) = item["command"].as_str() else {
                continue;
            };
            if let Some(child) = path.split_whitespace().nth(1) {
                assert!(text.contains(child), "missing {child} for {path}");
            }
        }
    }
    for (prefix, children) in group_children {
        let mut args = vec!["antigravity"];
        args.extend(prefix.iter().copied());
        args.push("--help");
        let out = fx.run(&args);
        assert!(out.status.success(), "{args:?} failed: {}", stderr_str(&out));
        let text = stdout_str(&out);
        for child in children {
            assert!(text.contains(child), "{args:?} missing child {child}:\n{text}");
        }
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
