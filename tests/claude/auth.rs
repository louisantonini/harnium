use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(prefix: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(format!("/tmp/{prefix}-{}-{n}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    dir.canonicalize().unwrap()
}

fn harnctl_bin() -> &'static str {
    env!("CARGO_BIN_EXE_harnctl")
}

fn write_fake_claude(dir: &Path, body: &str) {
    let bin = dir.join("claude");
    let version = crate::CLAUDE_TEST_VERSION;
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version} (Claude Code)'; exit 0; fi\n{body}\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
}

fn run_auth_status(bin_dir: &Path, home: &Path, extra_args: &[&str]) -> std::process::Output {
    let path = format!("{}:/usr/bin:/bin", bin_dir.display());
    Command::new(harnctl_bin())
        .args(["claude", "cli", "auth", "status"])
        .args(extra_args)
        .current_dir(home)
        .env_clear()
        .env("PATH", path)
        .env("HOME", home)
        .env("TMPDIR", home)
        .env("CLAUDE_CONFIG_DIR", home)
        .output()
        .unwrap()
}

#[test]
fn logged_out_redacts_paths_and_sets_no_traffic_env() {
    let root = temp_dir("cl-auth-out");
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let log = root.join("invoked.txt");

    let bin = root.join("claude");
    let version = crate::CLAUDE_TEST_VERSION;
    fs::write(
        &bin,
        format!(
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  printf '%s\n' "$*" >> "{0}"
  echo '{version} (Claude Code)'
  exit 0
fi
printf '%s|%s|%s\n' "$*" "$CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC" "$DISABLE_AUTOUPDATER" >> "{0}"
echo "secret-stderr-user@example.com" >&2
cat <<'EOF'
{{
  "loggedIn": false,
  "authMethod": "none",
  "apiProvider": "firstParty",
  "analyticsDisabled": true,
  "projectsDirectory": "/Users/alice/.claude/projects",
  "configDirectory": "/Users/alice/.claude",
  "loginExpiresAt": null,
  "consoleProfileSignInOffered": true
}}
EOF
exit 1
"#,
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();

    let out = run_auth_status(&root, &home, &[]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stderr.is_empty(),
        "stderr leaked: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let stdout = String::from_utf8(out.stdout).unwrap();
    for forbidden in [
        "alice",
        "/Users/alice",
        "secret-stderr-user@example.com",
    ] {
        assert!(!stdout.contains(forbidden), "leaked {forbidden}: {stdout}");
    }

    let body: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        body["meta"],
        json!({
            "harness": "claude",
            "namespace": "cli", "binding": "auth.status",
            "outcome": "observed"
        })
    );
    assert_eq!(
        body["result"],
        json!({
            "logged_in": false,
            "auth_method": "none",
            "provider": "firstParty",
            "analytics_disabled": true,
            "login_expires_at": null,
            "console_profile_sign_in_offered": true,
            "redacted": true,
            "redacted_fields": ["configDirectory", "projectsDirectory"],
        })
    );
    assert_eq!(
        fs::read_to_string(&log).unwrap().trim(),
        "--version\nauth status --json|1|1"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn logged_in_strips_identifying_account_fields_and_redacts_unknown_provider() {
    let root = temp_dir("cl-auth-in");
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();

    write_fake_claude(
        &root,
        r#"
cat <<'EOF'
{
  "loggedIn": true,
  "authMethod": "claude.ai",
  "apiProvider": "bedrock",
  "email": "private@example.com",
  "orgId": "org_secret_999",
  "orgName": "Private Corp",
  "subscriptionType": "enterprise",
  "apiKeySource": "keychain",
  "token": "sk-ant-never-leak"
}
EOF
exit 0
"#,
    );

    let out = run_auth_status(&root, &home, &[]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    for forbidden in [
        "private@example.com",
        "org_secret_999",
        "Private Corp",
        "enterprise",
        "keychain",
        "sk-ant-never-leak",
    ] {
        assert!(!stdout.contains(forbidden), "leaked {forbidden}: {stdout}");
    }
    let body: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        body["result"],
        json!({
            "logged_in": true,
            "auth_method": "claude.ai",
            "provider": "bedrock",
            "analytics_disabled": null,
            "login_expires_at": null,
            "console_profile_sign_in_offered": null,
            "redacted": true,
            "redacted_fields": [
                "apiKeySource",
                "email",
                "orgId",
                "orgName",
                "subscriptionType",
                "token",
            ],
        })
    );

    // Unrecognized/custom provider string must be redacted to null with explicit redacted indicator.
    write_fake_claude(
        &root,
        r#"
printf '{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"https://corp.internal/gateway","analyticsDisabled":false}\n'
exit 0
"#,
    );
    let out = run_auth_status(&root, &home, &[]);
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!stdout.contains("corp.internal"));
    let body: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        body["result"],
        json!({
            "logged_in": true,
            "auth_method": "oauth_token",
            "provider": null,
            "analytics_disabled": false,
            "login_expires_at": null,
            "console_profile_sign_in_offered": null,
            "redacted": true,
            "redacted_fields": ["apiProvider"],
        })
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn fails_closed_without_leaking_secrets_on_bad_exit_payload_or_args() {
    let root = temp_dir("cl-auth-fail");
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();

    // Exit code 1 disagreeing with loggedIn: true
    write_fake_claude(
        &root,
        r#"printf '{"loggedIn":true,"apiProvider":"firstParty"}\n'; exit 1"#,
    );
    let out = run_auth_status(&root, &home, &[]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());

    // Exit code 0 disagreeing with loggedIn: false
    write_fake_claude(
        &root,
        r#"printf '{"loggedIn":false,"apiProvider":"firstParty"}\n'; exit 0"#,
    );
    let out = run_auth_status(&root, &home, &[]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());

    // Unexpected exit code 2
    write_fake_claude(&root, r#"printf '{"loggedIn":false}\n'; exit 2"#);
    let out = run_auth_status(&root, &home, &[]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());

    // Malformed stdout containing secrets must fail closed without echoing secrets on stdout or stderr
    write_fake_claude(
        &root,
        r#"
echo "sk-ant-stdout-secret"
echo "sk-ant-stderr-secret" >&2
exit 1
"#,
    );
    let out = run_auth_status(&root, &home, &[]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("sk-ant-stdout-secret"),
        "leaked stdout secret: {stderr}"
    );
    assert!(
        !stderr.contains("sk-ant-stderr-secret"),
        "leaked stderr secret: {stderr}"
    );

    // Extra arguments rejected before running claude
    for bad in [
        &["--json"][..],
        &["--text"][..],
        &["--login"][..],
        &["extra"][..],
    ] {
        let out = run_auth_status(&root, &home, bad);
        assert!(!out.status.success(), "expected failure for {bad:?}");
        assert!(out.stdout.is_empty());
    }

    let _ = fs::remove_dir_all(&root);
}
