//! Fake-argv integration tests for Antigravity read-only plugin operations.
//!
//! Verification scope: exercises the public `harnctl antigravity` CLI (`cli plugin list`,
//! `cli plugin validate`, `bindings`, and `--help`) against a disposable local fake `agy`
//! executable in an isolated temporary directory with a sanitized environment. Never invokes
//! the real `agy` or `antigravity` binary, never accesses user data, accounts, or networks,
//! and does not claim live Antigravity CLI verification.

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const FAKE_AGY_SCRIPT: &str = r#"#!/usr/bin/python3
import json
import os
import sys
from pathlib import Path

log_path = Path(os.environ["FAKE_AGY_LOG"])
with log_path.open("a", encoding="utf-8") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\n")

args = sys.argv[1:]
if args == ["--version"]:
    sys.stdout.write(os.environ.get("FAKE_AGY_VERSION", "1.5.31") + "\n")
    sys.exit(0)

if args == ["plugin", "list", "--json"]:
    if "FAKE_AGY_STDERR" in os.environ:
        sys.stderr.write(os.environ["FAKE_AGY_STDERR"])
    sys.stdout.write(
        json.dumps({"plugins": [{"name": "demo-plugin", "enabled": True}]}) + "\n"
    )
    sys.exit(int(os.environ.get("FAKE_AGY_EXIT", "0")))

if (
    len(args) in (4, 5)
    and args[0] == "plugin"
    and args[1] == "validate"
    and args[-1] == "--json"
):
    target = args[2]
    strict = args[3] == "--strict" if len(args) == 5 else False
    if len(args) == 5 and not strict:
        sys.stderr.write(f"unexpected validate args: {args!r}\n")
        sys.exit(98)
    if "FAKE_AGY_STDERR" in os.environ:
        sys.stderr.write(os.environ["FAKE_AGY_STDERR"])
    code = int(os.environ.get("FAKE_AGY_EXIT", "0"))
    sys.stdout.write(
        json.dumps({"valid": code == 0, "target": target, "strict": strict}) + "\n"
    )
    sys.exit(code)

sys.stderr.write(f"unexpected fake agy argv: {args!r}\n")
sys.exit(99)
"#;

struct Fixture {
    dir: PathBuf,
    log_path: PathBuf,
    trace_path: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-ag-plugins-{name}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod temp dir");

        let fake_agy = dir.join("agy");
        fs::write(&fake_agy, FAKE_AGY_SCRIPT).expect("write fake agy");
        fs::set_permissions(&fake_agy, fs::Permissions::from_mode(0o700)).expect("chmod fake agy");

        let log_path = dir.join("argv.jsonl");
        let trace_path = dir.join("trace.jsonl");
        fs::write(&trace_path, "").expect("create trace file");

        Self {
            dir,
            log_path,
            trace_path,
        }
    }

    fn run(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let trace_arg = format!("--trace={}", self.trace_path.display());
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_harnctl"));
        cmd.arg("antigravity")
            .arg(trace_arg)
            .args(args)
            .current_dir(&self.dir)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.dir.display()))
            .env("HOME", &self.dir)
            .env("TMPDIR", &self.dir)
            .env("XDG_CONFIG_HOME", &self.dir)
            .env("XDG_CACHE_HOME", &self.dir)
            .env("BROWSER", "/usr/bin/false")
            .env("FAKE_AGY_LOG", &self.log_path);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.output().expect("execute harnctl")
    }

    fn reset_logs(&self) {
        let _ = fs::remove_file(&self.log_path);
        fs::write(&self.trace_path, "").expect("reset trace file");
    }

    fn recorded_argvs(&self) -> Vec<Vec<String>> {
        let Ok(content) = fs::read_to_string(&self.log_path) else {
            return Vec::new();
        };
        content
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str::<Vec<String>>(line).expect("valid argv json"))
            .collect()
    }

    fn trace_records(&self) -> Vec<Value> {
        let content = fs::read_to_string(&self.trace_path).expect("read trace");
        content
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str::<Value>(line).expect("valid trace json"))
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn path_str(p: &Path) -> &str {
    p.to_str().expect("utf-8 path")
}

#[test]
fn bindings_expose_readonly_plugin_contracts() {
    let fx = Fixture::new("caps");
    let out = fx.run(&["bindings"], &[]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: Value = serde_json::from_slice(&out.stdout).expect("bindings json");
    let result = &payload["result"];
    assert_eq!(result["version_match"], json!(true));
    assert_eq!(
        result["commands"]["cli plugin list"],
        json!("extensions.plugin.list")
    );
    assert_eq!(
        result["commands"]["cli plugin validate"],
        json!("extensions.plugin.validate")
    );

    let list_ref = &result["interfaces"]["cli"]["extensions.plugin.list"];
    assert_eq!(list_ref["implemented"], json!(true));
    assert!(list_ref.get("verified").is_none());
    assert_eq!(list_ref["available"], json!(true));
    assert_eq!(list_ref["command"], json!("cli plugin list"));
    assert_eq!(list_ref["contract"]["effect"], json!("read"));
    assert_eq!(list_ref["contract"]["output"]["mode"], json!("handoff"));
    assert_eq!(list_ref["contract"]["inputs"], json!([]));

    let validate_ref = &result["interfaces"]["cli"]["extensions.plugin.validate"];
    assert_eq!(validate_ref["implemented"], json!(true));
    assert!(validate_ref.get("verified").is_none());
    assert_eq!(validate_ref["available"], json!(true));
    assert_eq!(validate_ref["command"], json!("cli plugin validate"));
    assert_eq!(validate_ref["contract"]["effect"], json!("read"));
    assert_eq!(validate_ref["contract"]["output"]["mode"], json!("handoff"));

    let inputs = validate_ref["contract"]["inputs"]
        .as_array()
        .expect("validate inputs array");
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0]["name"], json!("TARGET"));
    assert_eq!(inputs[0]["required"], json!(true));
    assert_eq!(inputs[0]["type"], json!("string"));
    assert_eq!(inputs[1]["name"], json!("strict"));
    assert_eq!(inputs[1]["long"], json!("strict"));
    assert_eq!(inputs[1]["required"], json!(false));
    assert_eq!(inputs[1]["type"], json!("boolean"));

    for mutating in [
        "extensions.plugin.import",
        "extensions.plugin.install",
        "extensions.plugin.uninstall",
        "extensions.plugin.enable",
        "extensions.plugin.disable",
        "extensions.plugin.link",
    ] {
        assert!(
            result["interfaces"]["cli"].get(mutating).is_none(),
            "{mutating} must not be registered in runtime reference"
        );
    }
}

#[test]
fn plugin_list_hands_off_exact_readonly_json_argv_and_preserves_streams() {
    let fx = Fixture::new("list");
    let out = fx.run(&["cli", "plugin", "list"], &[]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());

    let stdout_json: Value = serde_json::from_slice(&out.stdout).expect("native stdout json");
    assert_eq!(
        stdout_json,
        json!({"plugins": [{"name": "demo-plugin", "enabled": true}]})
    );
    assert_eq!(
        fx.recorded_argvs(),
        vec![
            vec!["--version".to_owned()],
            vec!["plugin".to_owned(), "list".to_owned(), "--json".to_owned()],
        ]
    );
    assert_eq!(
        fx.trace_records(),
        vec![json!({
            "harness": "antigravity",
            "namespace": "cli", "binding": "extensions.plugin.list",
            "implementation": "cli",
            "outcome": "handoff_requested"
        })]
    );
}

#[test]
fn plugin_validate_hands_off_typed_target_and_optional_strict_flag() {
    let fx = Fixture::new("validate");

    let target_dir = fx.dir.join("sample plugin");
    let target = path_str(&target_dir);
    let out = fx.run(&["cli", "plugin", "validate", target], &[]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).expect("validate json");
    assert_eq!(
        body,
        json!({"valid": true, "target": target, "strict": false})
    );
    assert_eq!(
        fx.recorded_argvs(),
        vec![
            vec!["--version".to_owned()],
            vec![
                "plugin".to_owned(),
                "validate".to_owned(),
                target.to_owned(),
                "--json".to_owned(),
            ],
        ]
    );
    assert_eq!(
        fx.trace_records(),
        vec![json!({
            "harness": "antigravity",
            "namespace": "cli", "binding": "extensions.plugin.validate",
            "implementation": "cli",
            "outcome": "handoff_requested"
        })]
    );

    // --strict after TARGET
    fx.reset_logs();
    let out = fx.run(&["cli", "plugin", "validate", "./my-plugin", "--strict"], &[]);
    assert!(out.status.success());
    let body: Value = serde_json::from_slice(&out.stdout).expect("strict json");
    assert_eq!(
        body,
        json!({"valid": true, "target": "./my-plugin", "strict": true})
    );
    assert_eq!(
        fx.recorded_argvs(),
        vec![
            vec!["--version".to_owned()],
            vec![
                "plugin".to_owned(),
                "validate".to_owned(),
                "./my-plugin".to_owned(),
                "--strict".to_owned(),
                "--json".to_owned(),
            ],
        ]
    );

    // --strict before TARGET still produces canonical native argv order
    fx.reset_logs();
    let out = fx.run(&["cli", "plugin", "validate", "--strict", "market@catalog"], &[]);
    assert!(out.status.success());
    assert_eq!(
        fx.recorded_argvs(),
        vec![
            vec!["--version".to_owned()],
            vec![
                "plugin".to_owned(),
                "validate".to_owned(),
                "market@catalog".to_owned(),
                "--strict".to_owned(),
                "--json".to_owned(),
            ],
        ]
    );
}

#[test]
fn plugin_validate_preserves_native_nonzero_exit_status_and_streams() {
    let fx = Fixture::new("validate-fail");
    let out = fx.run(
        &["cli", "plugin", "validate", "./broken-plugin", "--strict"],
        &[
            ("FAKE_AGY_EXIT", "2"),
            ("FAKE_AGY_STDERR", "validation failed: missing manifest\n"),
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "validation failed: missing manifest\n"
    );
    let body: Value = serde_json::from_slice(&out.stdout).expect("validation failure json");
    assert_eq!(
        body,
        json!({"valid": false, "target": "./broken-plugin", "strict": true})
    );
    assert_eq!(
        fx.trace_records(),
        vec![json!({
            "harness": "antigravity",
            "namespace": "cli", "binding": "extensions.plugin.validate",
            "implementation": "cli",
            "outcome": "handoff_requested"
        })]
    );
}

#[test]
fn rejects_invalid_arguments_and_mutation_commands_without_plugin_handoff() {
    let fx = Fixture::new("reject");

    // Clap-level rejections: agy is never invoked at all.
    for args in [
        &["plugin", "list"][..],
        &["plugin", "validate", "./a"],
        &["cli", "plugin", "list", "--json"],
        &["cli", "plugin", "list", "--strict"],
        &["cli", "plugin", "list", "extra"],
        &["cli", "plugin", "validate"],
        &["cli", "plugin", "validate", "--strict"],
        &["cli", "plugin", "validate", "./a", "./b"],
        &["cli", "plugin", "validate", "./a", "--json"],
        &["cli", "plugin", "validate", "./a", "--unknown"],
        &["cli", "plugin", "validate", "./a", "--strict", "--strict"],
        &["cli", "plugin", "install", "./a"],
        &["cli", "plugin", "uninstall", "demo"],
        &["cli", "plugin", "enable", "demo"],
        &["cli", "plugin", "disable", "demo"],
        &["cli", "plugin", "import", "claude"],
        &["cli", "plugin", "link", "mp", "demo"],
    ] {
        fx.reset_logs();
        let out = fx.run(args, &[]);
        assert!(
            !out.status.success(),
            "expected failure for {args:?}, got success"
        );
        assert!(out.stdout.is_empty(), "expected empty stdout for {args:?}");
        assert!(
            fx.recorded_argvs().is_empty(),
            "agy must not be invoked for {args:?}, saw {:?}",
            fx.recorded_argvs()
        );
    }

    // Target-level validation rejections: version check may run, but `agy plugin ...` must never run.
    for args in [
        &["cli", "plugin", "validate", ""][..],
        &["cli", "plugin", "validate", "   "],
        &["cli", "plugin", "validate", "--", "-evil"],
        &["cli", "plugin", "validate", "--strict", "--", "--strict"],
    ] {
        fx.reset_logs();
        let out = fx.run(args, &[]);
        assert!(
            !out.status.success(),
            "expected target rejection for {args:?}"
        );
        assert!(out.stdout.is_empty(), "expected empty stdout for {args:?}");
        assert!(
            fx.recorded_argvs()
                .iter()
                .all(|argv| argv.first().map(String::as_str) != Some("plugin")),
            "agy plugin must not be invoked for {args:?}, saw {:?}",
            fx.recorded_argvs()
        );
        assert_eq!(
            fx.trace_records(),
            vec![json!({
                "harness": "antigravity",
                "namespace": "cli", "binding": "extensions.plugin.validate",
                "implementation": "cli",
                "outcome": "unknown"
            })]
        );
    }
}

#[test]
fn revision_mismatch_blocks_plugin_handoff_and_marks_unavailable() {
    let fx = Fixture::new("version");
    let env = [("FAKE_AGY_VERSION", "0.0.0")];

    let caps = fx.run(&["bindings"], &env);
    assert!(caps.status.success());
    let result = &serde_json::from_slice::<Value>(&caps.stdout).expect("caps json")["result"];
    assert_eq!(result["version_match"], json!(false));
    assert_eq!(
        result["interfaces"]["cli"]["extensions.plugin.list"]["available"],
        json!(false)
    );
    assert_eq!(
        result["interfaces"]["cli"]["extensions.plugin.validate"]["available"],
        json!(false)
    );

    for args in [
        &["cli", "plugin", "list"][..],
        &["cli", "plugin", "validate", "./my-plugin"],
    ] {
        fx.reset_logs();
        let out = fx.run(args, &env);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert_eq!(fx.recorded_argvs(), vec![vec!["--version".to_owned()]]);
        assert_eq!(fx.trace_records()[0]["outcome"], json!("unknown"));
    }
}

#[test]
fn help_lists_readonly_plugin_commands_without_invoking_agy() {
    let fx = Fixture::new("help");
    for args in [
        &["--help"][..],
        &["cli", "--help"],
        &["cli", "plugin", "--help"],
        &["cli", "plugin", "list", "--help"],
        &["cli", "plugin", "validate", "--help"],
    ] {
        let out = fx.run(args, &[]);
        assert!(out.status.success(), "help failed for {args:?}");
        assert!(
            fx.recorded_argvs().is_empty(),
            "help must not invoke agy for {args:?}"
        );
    }
    let root_help = fx.run(&["--help"], &[]);
    let root_text = String::from_utf8_lossy(&root_help.stdout);
    assert!(
        root_text.contains("cli"),
        "missing cli group in root help:\n{root_text}"
    );
    let cli_help = fx.run(&["cli", "--help"], &[]);
    let cli_text = String::from_utf8_lossy(&cli_help.stdout);
    assert!(
        cli_text.contains("plugin"),
        "missing plugin group in cli help:\n{cli_text}"
    );
    let plugin_help = fx.run(&["cli", "plugin", "--help"], &[]);
    let text = String::from_utf8_lossy(&plugin_help.stdout);
    assert!(
        text.contains("list"),
        "missing plugin list in help:\n{text}"
    );
    assert!(
        text.contains("validate"),
        "missing plugin validate in help:\n{text}"
    );
}
