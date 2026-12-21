//! Offline CLI integration tests for scoped `bindings` and `--summary`
//! across all harnesses using fake version-probe scripts on `PATH`.

use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_harnctl");
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct FakeEnv {
    dir: PathBuf,
}

impl FakeEnv {
    fn new() -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("harnctl-cli-scope-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");

        Self::write_fake(
            &dir.join("claude"),
            &format!("{} (Claude Code)", env!("CLAUDE_REVISION")),
        );
        Self::write_fake(
            &dir.join("codex"),
            &format!("codex-cli {}", env!("CODEX_REVISION")),
        );
        Self::write_fake(&dir.join("agy"), env!("ANTIGRAVITY_REVISION"));

        Self { dir }
    }

    fn write_fake(path: &PathBuf, version_line: &str) {
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then printf '%s\\n' '{version_line}'; exit 0; fi\nexit 99\n"
        );
        fs::write(path, script).expect("write fake harness script");
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("chmod fake script");
    }

    fn run(&self, args: &[&str]) -> Output {
        let path = format!("{}:/usr/bin:/bin", self.dir.display());
        Command::new(BIN)
            .env_clear()
            .env("PATH", path)
            .env("HOME", &self.dir)
            .env("TMPDIR", &self.dir)
            .env("CLAUDE_CONFIG_DIR", &self.dir)
            .env("CODEX_HOME", &self.dir)
            .env("XDG_CONFIG_HOME", &self.dir)
            .current_dir(&self.dir)
            .args(args)
            .output()
            .expect("run harnctl")
    }
}

impl Drop for FakeEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn parse_result(out: &Output) -> Value {
    assert!(
        out.status.success(),
        "command failed ({:?}):\nstdout: {}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let payload: Value = serde_json::from_slice(&out.stdout).expect("valid JSON stdout");
    payload["result"].clone()
}

#[test]
fn all_harnesses_expose_shell_safe_bindings_help_and_unfiltered_reports() {
    let env = FakeEnv::new();
    for (harness, expected_opts) in [
        ("claude", &["--summary", "PATH", "--instance", "--socket", "--sdk"][..]),
        ("codex", &["--summary", "PATH"][..]),
        ("antigravity", &["--summary", "PATH"][..]),
    ] {
        let help = env.run(&[harness, "bindings", "--help"]);
        assert!(help.status.success(), "{harness} --help failed");
        let text = String::from_utf8(help.stdout).expect("utf8 help");
        assert!(
            text.chars()
                .all(|c| !c.is_control() || c == '\n' || c == '\t'),
            "{harness} help contains unsafe control bytes: {text:?}"
        );
        for opt in expected_opts {
            assert!(text.contains(opt), "{harness} bindings --help missing {opt}:\n{text}");
        }

        let full = parse_result(&env.run(&[harness, "bindings"]));
        assert_eq!(full["harness"], harness);
        assert!(full["limits"].is_array(), "{harness} unfiltered keeps limits");
        assert!(
            full["counts"]["commands"].as_u64().unwrap() > 1,
            "{harness} unfiltered has multiple commands"
        );
    }
}

#[test]
fn codex_and_antigravity_scoped_full_reports_recount_totals_and_strip_unrelated_limits() {
    let env = FakeEnv::new();

    // Exact command that is also a parent prefix: `app-server turn events` + `app-server turn events stream`.
    let events = parse_result(&env.run(&["codex", "bindings", "app-server", "turn", "events"]));
    assert_eq!(events["counts"]["commands"], 2);
    assert!(events["commands"].get("app-server turn events").is_some());
    assert!(events["commands"].get("app-server turn events stream").is_some());
    assert_eq!(
        events["interfaces"].as_object().unwrap().keys().collect::<Vec<_>>(),
        vec!["app-server"]
    );
    assert_eq!(
        events["compatibility"].as_object().unwrap().keys().collect::<Vec<_>>(),
        vec!["app-server"]
    );
    assert!(events.get("limits").is_none());
    let implemented = events["counts"]["implemented"].as_u64().unwrap();
    let native = events["counts"]["native"].as_u64().unwrap();
    let derived = events["counts"]["derived"].as_u64().unwrap();
    assert_eq!(implemented, native + derived);
    assert_eq!(implemented, 2);

    // Command with parameter bindings (`cli launch` has 1 command + 8 parameter bindings).
    let launch = parse_result(&env.run(&["codex", "bindings", "cli", "launch"]));
    assert_eq!(launch["counts"]["commands"], 1);
    assert!(launch["counts"]["implemented"].as_u64().unwrap() > 1);
    assert!(launch["interfaces"]["cli"].get("launch.interactive").is_some());
    assert!(launch["interfaces"]["cli"].get("launch.control.model").is_some());
    assert_eq!(
        launch["counts"]["implemented"].as_u64().unwrap(),
        launch["counts"]["native"].as_u64().unwrap()
            + launch["counts"]["derived"].as_u64().unwrap()
    );

    // Leaf command with parameters.
    let steer = parse_result(&env.run(&["codex", "bindings", "app-server", "turn", "steer"]));
    assert_eq!(steer["counts"]["commands"], 1);
    assert!(steer["commands"].get("app-server turn steer").is_some());

    // Self-referential `bindings` path.
    let disc = parse_result(&env.run(&["codex", "bindings", "bindings"]));
    assert_eq!(disc["counts"], serde_json::json!({"commands": 1, "implemented": 1, "native": 0, "derived": 1}));
    assert_eq!(
        disc["interfaces"].as_object().unwrap().keys().collect::<Vec<_>>(),
        vec!["discovery"]
    );

    // Antigravity prefix scoping.
    let agy_acp = parse_result(&env.run(&["antigravity", "bindings", "acp", "session"]));
    assert!(agy_acp["counts"]["commands"].as_u64().unwrap() >= 2);
    for cmd_path in agy_acp["commands"].as_object().unwrap().keys() {
        assert!(cmd_path.starts_with("acp session "), "unexpected {cmd_path}");
    }
    assert_eq!(
        agy_acp["interfaces"].as_object().unwrap().keys().collect::<Vec<_>>(),
        vec!["acp"]
    );
    assert!(agy_acp.get("limits").is_none());

    // Claude prefix scoping for a command that is also a parent (`cli print` + `cli print stream`).
    let claude_print = parse_result(&env.run(&["claude", "bindings", "cli", "print"]));
    assert_eq!(claude_print["counts"]["commands"], 2);
    assert!(claude_print["commands"].get("cli print").is_some());
    assert!(claude_print["commands"].get("cli print stream").is_some());
    assert!(claude_print["interfaces"]["cli"].get("cli.print.model").is_some());
    assert_eq!(
        claude_print["interfaces"].as_object().unwrap().keys().collect::<Vec<_>>(),
        vec!["cli"]
    );
    assert!(claude_print.get("limits").is_none());
    assert!(claude_print.get("instance_id").is_none());

    // Claude interleaved `--sdk` and `PATH` tokens preserve availability parsing.
    let claude_sdk = parse_result(&env.run(&[
        "claude",
        "bindings",
        "sdk",
        "--sdk",
        "/nonexistent-sdk",
        "getSessionInfo",
    ]));
    assert_eq!(claude_sdk["counts"]["commands"], 1);
    assert_eq!(
        claude_sdk["interfaces"]["sdk"]["session.info"]["available"],
        false
    );
}

#[test]
fn summary_mode_emits_compact_index_and_rejects_unknown_or_invalid_paths() {
    let env = FakeEnv::new();

    for (harness, prefix) in [
        ("claude", &["cli", "print"][..]),
        ("codex", &["app-server", "turn"][..]),
        ("antigravity", &["cli"][..]),
    ] {
        let whole = parse_result(&env.run(&[harness, "bindings", "--summary"]));
        let full = parse_result(&env.run(&[harness, "bindings"]));
        assert_eq!(whole["counts"]["commands"], full["counts"]["commands"]);
        let cmds = whole["commands"].as_array().expect("summary commands array");
        assert_eq!(cmds.len() as u64, whole["counts"]["commands"].as_u64().unwrap());
        for entry in cmds {
            assert!(entry["path"].is_string());
            assert!(entry["description"].is_string());
            assert!(entry["effect"].is_string());
            assert!(entry.get("available").is_some());
            assert!(entry.get("contract").is_none(), "no schema dump in summary");
            assert!(entry.get("inputs").is_none(), "no inputs dump in summary");
        }

        let mut args = vec![harness, "bindings", "--summary"];
        args.extend_from_slice(prefix);
        let scoped = parse_result(&env.run(&args));
        let scoped_cmds = scoped["commands"].as_array().unwrap();
        assert!(!scoped_cmds.is_empty());
        assert!(scoped_cmds.len() < cmds.len());
        let expected_prefix = format!("{} ", prefix.join(" "));
        for entry in scoped_cmds {
            let p = entry["path"].as_str().unwrap();
            assert!(p == prefix.join(" ") || p.starts_with(&expected_prefix), "unexpected {p}");
        }
    }

    // Claude `--summary` interleaved with `--sdk` and `PATH`.
    let claude_interleaved = parse_result(&env.run(&[
        "claude",
        "bindings",
        "sdk",
        "--summary",
        "--sdk",
        "/nonexistent-sdk",
        "getSessionInfo",
    ]));
    assert_eq!(claude_interleaved["counts"], serde_json::json!({"commands": 1}));
    assert_eq!(claude_interleaved["commands"][0]["path"], "sdk getSessionInfo");
    assert_eq!(claude_interleaved["commands"][0]["available"], false);

    for bad_args in [
        &["claude", "bindings", "nonexistent"][..],
        &["claude", "bindings", "--summary", "nonexistent"],
        &["codex", "bindings", "nonexistent"],
        &["codex", "bindings", "--summary", "nonexistent"],
        &["codex", "bindings", "app-server", "turn", "stee"],
        &["codex", "bindings", ""],
        &["antigravity", "bindings", "nonexistent"],
        &["antigravity", "bindings", "--summary", "cli", "nope"],
    ] {
        let out = env.run(bad_args);
        assert!(!out.status.success(), "expected failure for {bad_args:?}");
        assert!(out.stdout.is_empty(), "expected empty stdout for {bad_args:?}");
        assert!(!out.stderr.is_empty(), "expected error on stderr for {bad_args:?}");
    }
}
