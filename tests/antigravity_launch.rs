//! Dedicated fake-binary tests for Antigravity launch controls in
//! `src/harnesses/antigravity/capabilities/launch.rs`:
//! - Typed `--effort none|low|medium|high|xhigh|max` and `--sandbox` launch controls
//! - Parameter-level coverage registration for `launch.model`, `launch.effort`, `launch.resume`,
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
    let mut args = vec!["launch"];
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
fn capabilities_report_registers_launch_parameter_controls() {
    let fx = Fixture::new("1.5.31");
    let out = fx.run(&["antigravity", "capabilities"]);
    assert!(out.status.success(), "stderr: {}", stderr_str(&out));

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse capabilities JSON");
    let caps = &payload["result"];
    assert_eq!(caps["version_match"], true);
    assert_eq!(caps["commands"]["launch"], "launch.interactive");

    assert!(
        caps["reference"].get("launch.resume").is_none(),
        "launch.resume must not duplicate session.resume"
    );
    for (op_id, group, param) in [
        ("launch.model", "launch", "model"),
        ("launch.effort", "launch", "effort"),
        ("session.resume", "session", "resume"),
        ("launch.sandbox", "launch", "sandbox"),
    ] {
        let entry = &caps["reference"][op_id];
        assert_eq!(entry["group"], group, "{op_id} group");
        assert_eq!(entry["implemented"], true, "{op_id} implemented");
        assert_eq!(
            entry["verified"], false,
            "{op_id} must not claim real verification"
        );
        assert_eq!(
            entry["available"], true,
            "{op_id} available on target version"
        );
        assert_eq!(entry["command"], "launch", "{op_id} command");
        assert_eq!(entry["parameter"], param, "{op_id} parameter");
        assert!(
            entry["contract"].is_null(),
            "{op_id} contract should be null"
        );
        let routes = entry["implementations"]
            .as_array()
            .expect("implementations");
        assert_eq!(routes.len(), 1, "{op_id} route count");
        assert_eq!(routes[0]["id"], "cli");
        assert_eq!(routes[0]["verified"], false);
        assert!(routes[0]["test"].is_null());
        assert!(routes[0]["tested_version"].is_null());
        assert!(routes[0]["scope"].is_null());
    }

    let inputs = caps["reference"]["launch.interactive"]["contract"]["inputs"]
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
}

#[test]
fn capabilities_marks_parameter_controls_unavailable_on_version_mismatch() {
    let fx = Fixture::new("0.0.0");
    let out = fx.run(&["antigravity", "capabilities"]);
    assert!(out.status.success(), "stderr: {}", stderr_str(&out));

    let payload: Value = serde_json::from_slice(&out.stdout).expect("parse capabilities JSON");
    let caps = &payload["result"];
    assert_eq!(caps["version_match"], false);
    assert_eq!(caps["counts"]["verified"], 0);

    for op_id in [
        "launch.model",
        "launch.effort",
        "session.resume",
        "launch.sandbox",
    ] {
        let entry = &caps["reference"][op_id];
        assert_eq!(entry["implemented"], true);
        assert_eq!(entry["verified"], false);
        assert_eq!(entry["available"], false);
    }

    let denied = fx.run(&["antigravity", "launch", "--effort", "high", "--sandbox"]);
    assert!(!denied.status.success());
    assert!(
        fx.read_argv_invocations().is_empty(),
        "fake agy must not be launched on version mismatch"
    );
}

#[test]
fn launch_help_exposes_parameter_control_descriptions() {
    let fx = Fixture::new("1.5.31");
    let out = fx.run(&["antigravity", "launch", "--help"]);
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
}

#[test]
fn launch_forwards_all_effort_levels_sandbox_model_resume_and_records_trace_controls() {
    let fx = Fixture::new("1.5.31");

    let bare = assert_launch_argv(&fx, &[], &[]);
    assert_eq!(bare["capability"], "launch.interactive");
    assert_eq!(bare["outcome"], "handoff_requested");
    assert_eq!(bare["controls"], serde_json::json!([]));

    for level in ["none", "low", "medium", "high", "xhigh", "max"] {
        let expected_flag = format!("--effort={level}");
        let trace = assert_launch_argv(&fx, &["--effort", level], &[expected_flag.as_str()]);
        assert_eq!(trace["controls"], serde_json::json!(["launch.effort"]));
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
            "--",
            "--log-file=/tmp/agy.log",
        ],
        &[
            "--model=gemini-2.5-pro",
            "--resume=sess-42",
            "--mode=plan",
            "--effort=xhigh",
            "--sandbox",
            "--log-file=/tmp/agy.log",
        ],
    );
    assert_eq!(
        combined["controls"],
        serde_json::json!([
            "launch.model",
            "launch.effort",
            "launch.sandbox",
            "session.resume"
        ])
    );
}

#[test]
fn launch_rejects_invalid_duplicate_and_conflicting_controls_without_invoking_agy() {
    let fx = Fixture::new("1.5.31");

    let cases: &[&[&str]] = &[
        // Invalid --effort values
        &["launch", "--effort", "ultra"],
        &["launch", "--effort", "HIGH"],
        &["launch", "--effort", ""],
        &["launch", "--effort", "-high"],
        // Duplicate typed controls
        &["launch", "--effort", "low", "--effort", "high"],
        &["launch", "--sandbox", "--sandbox"],
        &["launch", "--model", "a", "--model", "b"],
        &["launch", "--resume", "a", "--resume", "b"],
        // Invalid --model / --resume values
        &["launch", "--model", ""],
        &["launch", "--model", "   "],
        &["launch", "--model", "-bad"],
        &["launch", "--model", "bad\nvalue"],
        &["launch", "--resume", ""],
        &["launch", "--resume", "   "],
        &["launch", "--resume", "-bad"],
        &["launch", "--resume", "bad\x07id"],
        // Conflicting / duplicate native passthrough
        &["launch", "--", "--effort=high"],
        &["launch", "--", "--effort"],
        &["launch", "--effort", "low", "--", "--effort=high"],
        &["launch", "--", "--sandbox"],
        &["launch", "--", "--sandbox=true"],
        &["launch", "--sandbox", "--", "--no-sandbox"],
        &["launch", "--", "--no-sandbox"],
        &["launch", "--", "--model=foo"],
        &["launch", "--", "--resume=abc"],
        &["launch", "--", "--conversation=abc"],
        &["launch", "--", "-r"],
        &["launch", "--", "positional"],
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
        assert!(Path::new(&fx.dir).exists());
    }
}
