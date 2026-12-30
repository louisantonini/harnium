use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(format!("/tmp/{prefix}-{}-{n}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        Self(dir.canonicalize().unwrap())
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

fn harnctl_bin() -> &'static str {
    env!("CARGO_BIN_EXE_harnctl")
}

fn install_fake_claude(bin_dir: &Path, script: &str) {
    let fake = bin_dir.join("claude");
    fs::write(&fake, script).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
}

fn run_harnctl(bin_dir: &Path, home: &Path, args: &[&str]) -> std::process::Output {
    let path_env = format!("{}:/usr/bin:/bin", bin_dir.display());
    Command::new(harnctl_bin())
        .args(args)
        .current_dir(home)
        .env_clear()
        .env("PATH", path_env)
        .env("HOME", home)
        .env("TMPDIR", home)
        .env("CLAUDE_CONFIG_DIR", home.join(".claude"))
        .output()
        .unwrap()
}

#[test]
fn agents_lists_json_and_forwards_canonical_cwd_and_all() {
    let tmp = TempDir::new("claude-agents-int-ok");
    let bin_dir = tmp.path().join("bin");
    let home = tmp.path().join("home");
    let proj = tmp.path().join("proj-a");
    let proj_link = tmp.path().join("proj-link");
    let log_file = tmp.path().join("calls.log");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::create_dir_all(&proj).unwrap();
    symlink(&proj, &proj_link).unwrap();

    install_fake_claude(
        &bin_dir,
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{}"
case "$1" in
--version) echo '2.1.358 (Claude Code)' ;;
agents)
  echo '[{{"pid":123,"kind":"interactive","cwd":"{}","sessionId":"11111111-2222-4333-8444-555555555555"}}]'
  ;;
*) exit 99 ;;
esac
"#,
            log_file.display(),
            proj.display()
        ),
    );

    let out = run_harnctl(&bin_dir, &home, &["claude", "--trace", "cli", "agents"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["meta"]["harness"], "claude");
    assert_eq!(payload["meta"]["binding"], "agents");
    assert_eq!(payload["meta"]["outcome"], "observed");
    assert_eq!(
        payload["result"],
        json!([{
            "pid": 123,
            "kind": "interactive",
            "cwd": proj.to_string_lossy(),
            "sessionId": "11111111-2222-4333-8444-555555555555"
        }])
    );
    let trace: Value = serde_json::from_slice(&out.stderr).unwrap();
    let mut expected = payload["meta"].clone();
    expected["controls"] = json!([]);
    assert_eq!(trace, expected);

    let link_str = proj_link.to_string_lossy().into_owned();
    let out = run_harnctl(
        &bin_dir,
        &home,
        &["claude", "--trace", "cli", "agents", "--all", "--cwd", &link_str],
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let trace: Value = serde_json::from_slice(&out.stderr).unwrap();
    expected["controls"] = json!(["agents.all", "agents.cwd"]);
    assert_eq!(trace, expected);

    let calls = fs::read_to_string(&log_file).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(
        lines,
        vec![
            "--version".to_owned(),
            "agents --json".to_owned(),
            "--version".to_owned(),
            format!("agents --json --all --cwd {}", proj.display()),
        ]
    );
}

#[test]
fn rejects_malformed_version_before_dispatch() {
    let tmp = TempDir::new("claude-agents-version");
    let bin = tmp.path();
    for suffix in [
        " arbitrary text",
        " (Other)",
        "\n (Claude Code)",
        " (Claude Code)\nextra",
    ] {
        install_fake_claude(
            bin,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '{}{suffix}'; else touch dispatched; echo '[]'; fi\n",
                crate::CLAUDE_TEST_VERSION
            ),
        );
        let out = run_harnctl(bin, bin, &["claude", "cli", "agents"]);
        assert!(!out.status.success(), "accepted suffix {suffix:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("Claude returned an unrecognized version"));
        assert!(!bin.join("dispatched").exists());
    }
}

#[test]
fn agents_fails_closed_before_provider_on_invalid_and_dispatch_args() {
    let tmp = TempDir::new("claude-agents-int-bad-args");
    let bin_dir = tmp.path().join("bin");
    let home = tmp.path().join("home");
    let file = tmp.path().join("not-a-dir.txt");
    let log_file = tmp.path().join("calls.log");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::write(&file, "x").unwrap();

    install_fake_claude(
        &bin_dir,
        &format!(
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo '{} (Claude Code)'; exit 0; fi
echo "CALLED:$*" >> "{}"
exit 0
"#,
            crate::CLAUDE_TEST_VERSION,
            log_file.display()
        ),
    );

    let missing = tmp.path().join("missing-dir").to_string_lossy().into_owned();
    let file_str = file.to_string_lossy().into_owned();

    for bad_args in [
        vec!["claude", "agents"],
        vec!["claude", "cli", "agents", "--json"],
        vec!["claude", "cli", "agents", "--cwd", &missing],
        vec!["claude", "cli", "agents", "--cwd", &file_str],
        vec!["claude", "cli", "agents", "--cwd", ""],
        vec!["claude", "cli", "agents", "--all", "--all"],
        vec!["claude", "cli", "agents", "--dangerously-skip-permissions"],
        vec!["claude", "cli", "agents", "--model", "sonnet"],
        vec!["claude", "cli", "agents", "--permission-mode", "plan"],
        vec!["claude", "cli", "agents", "--restricted"],
        vec!["claude", "cli", "agents", "extra"],
    ] {
        let out = run_harnctl(&bin_dir, &home, &bad_args);
        assert!(!out.status.success(), "expected failure for {bad_args:?}");
        assert!(out.stdout.is_empty(), "expected empty stdout for {bad_args:?}");
    }
    assert!(
        !log_file.exists(),
        "fake claude should not have been invoked on rejected inputs"
    );
}

#[test]
fn agents_fails_closed_on_malformed_json_wrong_shape_and_provider_error() {
    let tmp = TempDir::new("claude-agents-int-bad-output");
    let bin_dir = tmp.path().join("bin");
    let home = tmp.path().join("home");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(home.join(".claude")).unwrap();

    for script in [
        "#!/bin/sh\necho '{\"not\":\"an array\"}'\n",
        "#!/bin/sh\necho '[\"not-an-object\"]'\n",
        "#!/bin/sh\necho 'not-json'\n",
        "#!/bin/sh\necho 'provider boom' >&2; exit 2\n",
    ] {
        let script = script.replacen(
            "#!/bin/sh",
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo '2.1.358 (Claude Code)'; exit 0; fi"#,
            1,
        );
        install_fake_claude(&bin_dir, &script);
        let out = run_harnctl(&bin_dir, &home, &["claude", "--trace", "cli", "agents"]);
        assert!(!out.status.success(), "expected failure for script: {script}");
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&out.stderr);
        let trace: Value = stderr
            .lines()
            .find_map(|line| serde_json::from_str(line).ok())
            .unwrap_or_else(|| panic!("missing trace in {stderr:?}"));
        assert_eq!(trace["binding"], "agents");
        assert_eq!(trace["outcome"], "unknown");
    }
}

#[test]
fn cli_logs_missing_id_skips_agents_on_empty_pinned_config_dir_and_preserves_other_revisions() {
    let tmp = TempDir::new("claude-logs-empty-cfg");
    let bin_dir = tmp.path().join("bin");
    let home = tmp.path().join("home");
    let cfg = home.join(".claude");
    let log_file = tmp.path().join("calls.log");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&cfg).unwrap();

    // 1. Pinned revision + empty CLAUDE_CONFIG_DIR: must NOT invoke `claude agents` (or `claude logs`).
    install_fake_claude(
        &bin_dir,
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{}"
case "$1" in
--version) echo '{} (Claude Code)' ;;
*) exit 99 ;;
esac
"#,
            log_file.display(),
            "2.1.358"
        ),
    );
    let out = run_harnctl(
        &bin_dir,
        &home,
        &["claude", "--trace", "cli", "logs", "missing-id"],
    );
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no listed session with that exact id"), "{stderr}");
    let calls = fs::read_to_string(&log_file).unwrap();
    assert_eq!(calls.lines().collect::<Vec<_>>(), vec!["--version"]);
    assert_eq!(fs::read_dir(&cfg).unwrap().count(), 0);

    // 2. When jobs/ exists, `claude agents --json --all` is invoked and exact ID matching still applies.
    fs::remove_file(&log_file).unwrap();
    fs::create_dir_all(cfg.join("jobs")).unwrap();
    install_fake_claude(
        &bin_dir,
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{}"
case "$1" in
--version) echo '{} (Claude Code)' ;;
agents) echo '[{{"kind":"background","id":"abcd1234","state":"running","pid":77}}]' ;;
logs) echo "native-log:$2" ;;
*) exit 99 ;;
esac
"#,
            log_file.display(),
            "2.1.358"
        ),
    );
    let partial = run_harnctl(&bin_dir, &home, &["claude", "cli", "logs", "abcd"]);
    assert!(!partial.status.success());
    assert!(partial.stdout.is_empty());
    let exact = run_harnctl(&bin_dir, &home, &["claude", "cli", "logs", "abcd1234"]);
    assert!(exact.status.success(), "{}", String::from_utf8_lossy(&exact.stderr));
    assert_eq!(String::from_utf8_lossy(&exact.stdout), "native-log:abcd1234\n");

    // 3. Non-pinned revision is rejected by the CLI gate before delegating.
    let empty_cfg = tmp.path().join("other-cfg");
    fs::create_dir_all(&empty_cfg).unwrap();
    fs::remove_file(&log_file).unwrap();
    install_fake_claude(
        &bin_dir,
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{}"
case "$1" in
--version) echo 'other (Claude Code)' ;;
agents) echo '[{{"kind":"background","id":"xyz999","state":"running","pid":88}}]' ;;
logs) echo "other-log:$2" ;;
*) exit 99 ;;
esac
"#,
            log_file.display()
        ),
    );
    let path_env = format!("{}:/usr/bin:/bin", bin_dir.display());
    let other = Command::new(harnctl_bin())
        .args(["claude", "cli", "logs", "xyz999"])
        .current_dir(&home)
        .env_clear()
        .env("PATH", path_env)
        .env("HOME", &home)
        .env("TMPDIR", &home)
        .env("CLAUDE_CONFIG_DIR", &empty_cfg)
        .output()
        .unwrap();
    assert!(!other.status.success());
    assert!(other.stdout.is_empty());
    let calls = fs::read_to_string(&log_file).unwrap();
    assert_eq!(calls.lines().collect::<Vec<_>>(), vec!["--version"]);
}
