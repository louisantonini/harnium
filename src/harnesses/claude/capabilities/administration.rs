use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use serde_json::{Value, json};
use std::process::{Command, Stdio};

const MAX_AUTH_STATUS_BYTES: usize = 64 * 1024;
const SAFE_PROVIDERS: &[&str] = &["firstParty", "bedrock", "vertex", "foundry"];

const AUTH_STATUS_SHAPE: Shape = Shape::Object(&[
    ("logged_in", Shape::Boolean),
    ("provider", Shape::Nullable(&Shape::String)),
]);

const AUTH_STATUS: Binding = Binding::new(
    "cli.auth.status",
    "Report read-only authentication status without identifying data",
    "claude auth status --help",
    &Implementation::native(Target::Global(auth_status)).tested_on(
        "2.1.332",
        "tests/claude_auth.py",
        "logged-out isolated fake home",
    ),
)
.bind(Contract::read(
    "cli auth status",
    Vec::new,
    AUTH_STATUS_SHAPE,
));

#[rustfmt::skip]
pub const INVENTORY:&[Binding]=&[
    Binding::discovered("cli",
        "cli.auth.login",
        "Sign in to Claude",
        "claude auth login --help · /login",
    ),
    Binding::discovered("cli",
        "cli.auth.logout",
        "Sign out of the current account",
        "claude auth logout --help · /logout",
    ),
    AUTH_STATUS,
    Binding::discovered("cli",
        "cli.doctor",
        "Inspect installation and settings health",
        "claude doctor --help",
    ),
    Binding::discovered("cli",
        "cli.gateway",
        "Run the enterprise authentication and telemetry gateway",
        "claude gateway --help",
    ),
    Binding::discovered("cli",
        "cli.import",
        "Import configuration from another coding agent",
        "claude import --help · /import",
    ),
    Binding::discovered("cli",
        "cli.import.preview",
        "Preview a configuration import",
        "claude import --help · --dry-run",
    ),
    Binding::discovered("cli",
        "cli.install",
        "Install a selected native build",
        "claude install --help · /install",
    ),
    Binding::discovered("cli",
        "cli.update",
        "Check for updates and apply an available update",
        "claude update --help",
    ),
    Binding::discovered("cli",
        "cli.setup-token",
        "Set up a long-lived subscription token",
        "claude setup-token --help",
    ),
    Binding::discovered("cli",
        "cli.purge",
        "Delete local Claude data for selected projects",
        "claude purge --help",
    ),
    Binding::discovered("cli",
        "cli.purge.preview",
        "Preview deletion of local project data",
        "claude purge --help · --dry-run",
    ),
    Binding::discovered("cli",
        "cli.ultrareview",
        "Request cloud review of a branch or pull request",
        "claude ultrareview --help · /ultrareview",
    ),
    query!("skills.list",supportedCommands,"List available session skills and slash commands"),
    query!("skills.reload",reloadSkills,"Refresh available skills from disk","/reload-skills"),
    query!("styles.reload",reloadOutputStyles,"Refresh available output styles"),
    query!("account.info",accountInfo,"Read account information for the running query"),
];

fn auth_status(args: &[String]) -> Result<Output> {
    if !args.is_empty() {
        return Err("expected no arguments".into());
    }
    let output = Command::new(super::NAME)
        .args(["auth", "status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("DISABLE_AUTOUPDATER", "1")
        .output()
        .map_err(|_| "failed to run claude auth status")?;
    parse_auth_status_output(output.status.code(), &output.stdout).map(Output::Json)
}

fn parse_auth_status_output(exit_code: Option<i32>, stdout: &[u8]) -> Result<Value> {
    let expected_logged_in = match exit_code {
        Some(0) => true,
        Some(1) => false,
        Some(_) => return Err("claude auth status failed with unexpected exit status".into()),
        None => return Err("claude auth status terminated by signal".into()),
    };
    if stdout.is_empty() {
        return Err("claude auth status returned empty output".into());
    }
    if stdout.len() > MAX_AUTH_STATUS_BYTES {
        return Err("claude auth status output exceeded size limit".into());
    }
    let raw: Value =
        serde_json::from_slice(stdout).map_err(|_| "claude auth status returned invalid JSON")?;
    let obj = raw
        .as_object()
        .ok_or("claude auth status returned non-object JSON")?;
    let logged_in = obj
        .get("loggedIn")
        .and_then(Value::as_bool)
        .ok_or("claude auth status missing boolean loggedIn")?;
    if logged_in != expected_logged_in {
        return Err("claude auth status exit status disagreed with loggedIn state".into());
    }
    let provider = match obj.get("apiProvider") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => SAFE_PROVIDERS
            .iter()
            .copied()
            .find(|&allowed| allowed == value),
        Some(_) => return Err("claude auth status returned invalid apiProvider type".into()),
    };
    Ok(json!({
        "logged_in": logged_in,
        "provider": provider,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_logged_out_and_strips_identifying_fields() {
        let raw = br#"{
            "loggedIn": false,
            "authMethod": "none",
            "apiProvider": "firstParty",
            "analyticsDisabled": true,
            "projectsDirectory": "/Users/alice/.claude/projects",
            "configDirectory": "/Users/alice/.claude",
            "loginExpiresAt": null,
            "consoleProfileSignInOffered": true
        }"#;
        let result = parse_auth_status_output(Some(1), raw).unwrap();
        assert_eq!(
            result,
            json!({"logged_in": false, "provider": "firstParty"})
        );
        assert!(AUTH_STATUS_SHAPE.accepts(&result));
    }

    #[test]
    fn parses_logged_in_allowlisted_providers_and_strips_account_data() {
        for provider in SAFE_PROVIDERS {
            let raw = json!({
                "loggedIn": true,
                "authMethod": "claude.ai",
                "apiProvider": provider,
                "email": "alice@example.com",
                "orgId": "org_12345",
                "orgName": "Secret Org",
                "subscriptionType": "max",
                "apiKeySource": "ANTHROPIC_API_KEY",
                "accessToken": "sk-ant-secret",
                "projectsDirectory": "/Users/alice/.claude/projects",
                "configDirectory": "/Users/alice/.claude"
            })
            .to_string();
            let result = parse_auth_status_output(Some(0), raw.as_bytes()).unwrap();
            assert_eq!(result, json!({"logged_in": true, "provider": provider}));
            assert!(AUTH_STATUS_SHAPE.accepts(&result));
        }
    }

    #[test]
    fn omits_unrecognized_or_potentially_identifying_provider() {
        for unsafe_provider in [
            "https://gateway.corp.internal",
            "acme-enterprise",
            "alice@example.com",
            "",
            "firstParty ",
            "BEDROCK",
        ] {
            let raw = json!({
                "loggedIn": true,
                "apiProvider": unsafe_provider,
            })
            .to_string();
            let result = parse_auth_status_output(Some(0), raw.as_bytes()).unwrap();
            assert_eq!(result, json!({"logged_in": true, "provider": null}));
        }

        let missing = br#"{"loggedIn": false}"#;
        assert_eq!(
            parse_auth_status_output(Some(1), missing).unwrap(),
            json!({"logged_in": false, "provider": null})
        );

        let null_provider = br#"{"loggedIn": false, "apiProvider": null}"#;
        assert_eq!(
            parse_auth_status_output(Some(1), null_provider).unwrap(),
            json!({"logged_in": false, "provider": null})
        );
    }

    #[test]
    fn fails_closed_on_mismatched_exit_or_malformed_payload() {
        // Exit code disagrees with loggedIn
        assert!(parse_auth_status_output(Some(0), br#"{"loggedIn": false}"#).is_err());
        assert!(parse_auth_status_output(Some(1), br#"{"loggedIn": true}"#).is_err());
        // Unexpected exit code or signal
        assert!(parse_auth_status_output(Some(2), br#"{"loggedIn": false}"#).is_err());
        assert!(parse_auth_status_output(None, br#"{"loggedIn": false}"#).is_err());
        // Empty, non-JSON, non-object, missing/non-bool loggedIn, non-string apiProvider
        assert!(parse_auth_status_output(Some(1), b"").is_err());
        let secret_err = parse_auth_status_output(Some(1), b"sk-ant-secret-token").unwrap_err();
        assert!(!secret_err.to_string().contains("sk-ant-secret-token"));
        assert!(parse_auth_status_output(Some(1), b"[]").is_err());
        assert!(parse_auth_status_output(Some(1), br#"{"apiProvider": "firstParty"}"#).is_err());
        assert!(parse_auth_status_output(Some(1), br#"{"loggedIn": "false"}"#).is_err());
        assert!(
            parse_auth_status_output(Some(1), br#"{"loggedIn": false, "apiProvider": 42}"#)
                .is_err()
        );
        // Oversized payload
        let huge = vec![b' '; MAX_AUTH_STATUS_BYTES + 1];
        assert!(parse_auth_status_output(Some(1), &huge).is_err());
    }

    #[test]
    fn rejects_extra_arguments() {
        for args in [
            vec!["--json".into()],
            vec!["--text".into()],
            vec!["--help".into()],
            vec!["extra".into()],
            vec!["".into()],
        ] {
            assert!(
                crate::harnesses::claude::dispatch(&AUTH_STATUS, &args).is_err(),
                "expected error for args {args:?}"
            );
        }
    }
}
