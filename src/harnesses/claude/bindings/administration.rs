use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::process::{Command, Stdio};

const MAX_AUTH_STATUS_BYTES: usize = 64 * 1024;
const SAFE_PROVIDERS: &[&str] = &[
    "firstParty",
    "bedrock",
    "vertex",
    "foundry",
    "anthropicAws",
    "anthropicGoogleCloud",
    "mantle",
    "gateway",
];

const AUTH_STATUS_SHAPE: Shape = Shape::Object(&[
    ("logged_in", Shape::Boolean),
    ("auth_method", Shape::Nullable(&Shape::String)),
    ("provider", Shape::Nullable(&Shape::String)),
    ("analytics_disabled", Shape::Nullable(&Shape::Boolean)),
    ("login_expires_at", Shape::Any),
    (
        "console_profile_sign_in_offered",
        Shape::Nullable(&Shape::Boolean),
    ),
    ("redacted", Shape::Boolean),
    ("redacted_fields", Shape::Array(&Shape::String)),
]);

const AUTH_STATUS: Binding = Binding::new(
    "auth.status",
    "Report read-only authentication status without identifying data",
    &Target::Call(auth_status),
)
.bind(Contract::read(
    "cli auth status",
    Vec::new,
    AUTH_STATUS_SHAPE,
));

pub const BINDINGS: &[Binding] = &[AUTH_STATUS];

fn auth_status(_matches: &crate::core::Inputs) -> Result<Output> {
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

fn is_safe_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !value.starts_with("sk-")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_safe_timestamp(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 40
        && value.bytes().any(|b| b.is_ascii_digit())
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'T' | b':' | b'.' | b'+' | b'Z'))
}

fn optional_bool_field(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Value> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(Value::Bool(b)) => Ok(Value::Bool(*b)),
        Some(_) => Err(format!("claude auth status returned invalid {key} type").into()),
    }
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

    let mut redacted_fields = BTreeSet::new();
    let provider = match obj.get("apiProvider") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(value)) => {
            if let Some(&allowed) = SAFE_PROVIDERS.iter().find(|&&allowed| allowed == value) {
                Value::String(allowed.to_owned())
            } else {
                redacted_fields.insert("apiProvider".to_owned());
                Value::Null
            }
        }
        Some(_) => return Err("claude auth status returned invalid apiProvider type".into()),
    };
    let auth_method = match obj.get("authMethod") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(value)) => {
            if is_safe_token(value) {
                Value::String(value.clone())
            } else {
                redacted_fields.insert("authMethod".to_owned());
                Value::Null
            }
        }
        Some(_) => return Err("claude auth status returned invalid authMethod type".into()),
    };
    let analytics_disabled = optional_bool_field(obj, "analyticsDisabled")?;
    let console_profile_sign_in_offered =
        optional_bool_field(obj, "consoleProfileSignInOffered")?;
    let login_expires_at = match obj.get("loginExpiresAt") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Value::Number(n.clone()),
        Some(Value::String(s)) => {
            if is_safe_timestamp(s) {
                Value::String(s.clone())
            } else {
                redacted_fields.insert("loginExpiresAt".to_owned());
                Value::Null
            }
        }
        Some(_) => return Err("claude auth status returned invalid loginExpiresAt type".into()),
    };

    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "loggedIn"
                | "apiProvider"
                | "authMethod"
                | "analyticsDisabled"
                | "loginExpiresAt"
                | "consoleProfileSignInOffered"
        ) {
            if is_safe_token(key) {
                redacted_fields.insert(key.clone());
            } else {
                redacted_fields.insert("[nonstandard_field]".to_owned());
            }
        }
    }

    let redacted = !redacted_fields.is_empty();
    Ok(json!({
        "logged_in": logged_in,
        "auth_method": auth_method,
        "provider": provider,
        "analytics_disabled": analytics_disabled,
        "login_expires_at": login_expires_at,
        "console_profile_sign_in_offered": console_profile_sign_in_offered,
        "redacted": redacted,
        "redacted_fields": redacted_fields.into_iter().collect::<Vec<_>>(),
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
        assert!(AUTH_STATUS_SHAPE.accepts(&result));
    }

    #[test]
    fn parses_logged_in_allowlisted_providers_and_strips_account_data() {
        for provider in SAFE_PROVIDERS {
            let raw = json!({
                "loggedIn": true,
                "authMethod": "claude.ai",
                "apiProvider": provider,
                "analyticsDisabled": false,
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
            assert_eq!(
                result,
                json!({
                    "logged_in": true,
                    "auth_method": "claude.ai",
                    "provider": provider,
                    "analytics_disabled": false,
                    "login_expires_at": null,
                    "console_profile_sign_in_offered": null,
                    "redacted": true,
                    "redacted_fields": [
                        "accessToken",
                        "apiKeySource",
                        "configDirectory",
                        "email",
                        "orgId",
                        "orgName",
                        "projectsDirectory",
                        "subscriptionType",
                    ],
                })
            );
            assert!(AUTH_STATUS_SHAPE.accepts(&result));
        }
    }

    #[test]
    fn omits_unrecognized_or_potentially_identifying_provider_with_explicit_flag() {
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
                "authMethod": "oauth_token",
                "apiProvider": unsafe_provider,
                "analyticsDisabled": true,
            })
            .to_string();
            let result = parse_auth_status_output(Some(0), raw.as_bytes()).unwrap();
            assert_eq!(
                result,
                json!({
                    "logged_in": true,
                    "auth_method": "oauth_token",
                    "provider": null,
                    "analytics_disabled": true,
                    "login_expires_at": null,
                    "console_profile_sign_in_offered": null,
                    "redacted": true,
                    "redacted_fields": ["apiProvider"],
                })
            );
            assert!(!result.to_string().contains(unsafe_provider) || unsafe_provider.is_empty());
        }

        // Unsafe authMethod and loginExpiresAt are also redacted explicitly.
        let unsafe_auth = json!({
            "loggedIn": true,
            "authMethod": "https://sso.corp.internal/token",
            "apiProvider": "firstParty",
            "loginExpiresAt": "secret-token-leak",
        })
        .to_string();
        let res_unsafe = parse_auth_status_output(Some(0), unsafe_auth.as_bytes()).unwrap();
        assert_eq!(
            res_unsafe,
            json!({
                "logged_in": true,
                "auth_method": null,
                "provider": "firstParty",
                "analytics_disabled": null,
                "login_expires_at": null,
                "console_profile_sign_in_offered": null,
                "redacted": true,
                "redacted_fields": ["authMethod", "loginExpiresAt"],
            })
        );

        let clean = br#"{"loggedIn": false}"#;
        assert_eq!(
            parse_auth_status_output(Some(1), clean).unwrap(),
            json!({
                "logged_in": false,
                "auth_method": null,
                "provider": null,
                "analytics_disabled": null,
                "login_expires_at": null,
                "console_profile_sign_in_offered": null,
                "redacted": false,
                "redacted_fields": [],
            })
        );

        let null_provider = br#"{"loggedIn": false, "apiProvider": null}"#;
        assert_eq!(
            parse_auth_status_output(Some(1), null_provider).unwrap(),
            json!({
                "logged_in": false,
                "auth_method": null,
                "provider": null,
                "analytics_disabled": null,
                "login_expires_at": null,
                "console_profile_sign_in_offered": null,
                "redacted": false,
                "redacted_fields": [],
            })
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
        // Empty, non-JSON, non-object, missing/non-bool loggedIn, non-string apiProvider/authMethod/analyticsDisabled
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
        assert!(
            parse_auth_status_output(Some(1), br#"{"loggedIn": false, "authMethod": 42}"#).is_err()
        );
        assert!(
            parse_auth_status_output(
                Some(1),
                br#"{"loggedIn": false, "analyticsDisabled": "true"}"#
            )
            .is_err()
        );
        // Oversized payload
        let huge = vec![b' '; MAX_AUTH_STATUS_BYTES + 1];
        assert!(parse_auth_status_output(Some(1), &huge).is_err());
    }

    #[test]
    fn rejects_extra_arguments() {
        for args in [
            vec!["--json"],
            vec!["--text"],
            vec!["--help"],
            vec!["extra"],
            vec![""],
        ] {
            let mut argv = vec!["auth-status"];
            argv.extend_from_slice(&args);
            assert!(
                AUTH_STATUS
                    .contract
                    .expect("auth status contract")
                    .parser()
                    .try_get_matches_from(argv)
                    .is_err(),
                "expected error for args {args:?}"
            );
        }
    }
}
