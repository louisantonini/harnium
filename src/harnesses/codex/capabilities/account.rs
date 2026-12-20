use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, NeutralWorkdir, codex_stdio_command,
};
use clap::ArgMatches;
use serde_json::{Value, json};
use std::process::Command;

const PLAN_TYPES: [&str; 23] = [
    "free",
    "go",
    "plus",
    "pro",
    "prolite",
    "promax",
    "team",
    "self_serve_business_prolite",
    "self_serve_business_usage_based",
    "business",
    "ent26",
    "hc_consumption",
    "law",
    "finserv",
    "enterprise_cbp_automation",
    "enterprise_cbp_usage_based",
    "enterprise",
    "edu",
    "edu_plus",
    "edu_pro",
    "sci",
    "sci_plus",
    "unknown",
];

const ACCOUNT_READ_RESPONSE: Shape = Shape::Object(&[
    ("authenticated", Shape::Boolean),
    ("authType", Shape::Nullable(&Shape::String)),
    ("planType", Shape::Nullable(&Shape::String)),
    ("requiresOpenaiAuth", Shape::Boolean),
    (
        "usesCodexManagedCredentials",
        Shape::Nullable(&Shape::Boolean),
    ),
]);

const APP_SERVER_READ: &[Implementation] = &[Implementation {
    id: "app-server",
    interface: "App Server (stdio)",
    custom: false,
    target: Target::Library(read),
    tested: None,
}
.tested_on(
    "0.179.0",
    "tests/codex_account.py",
    "disposable stdio App Server against isolated local Codex account fixtures (refreshToken=false, sanitised status only)",
)];

pub const INVENTORY: &[Operation] = &[Operation::new(
    "protocol.account.read",
    "Read sanitised account and authentication status without tokens, emails, or identifying fields (refreshToken=false) via disposable stdio App Server",
    "client->server account/read · app-server-protocol/src/protocol/common.rs#ClientRequest::GetAccount",
    APP_SERVER_READ,
)
.bind(Contract::read(
    "app-server account read",
    Vec::new,
    ACCOUNT_READ_RESPONSE,
))];

pub fn read(_args: &ArgMatches) -> Result<Output> {
    let workdir = NeutralWorkdir::new()?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(workdir.path());
    let response = read_with_command(cmd, Config::default())?;
    Ok(Output::Json(response))
}

fn read_with_command(command: Command, config: Config) -> Result<Value> {
    let mut client = AppServerClient::connect(command, config)?;
    let raw = client.request_raw("account/read", Some(json!({ "refreshToken": false })))?;
    client.shutdown()?;
    sanitize_account_response(raw)
}

fn sanitize_account_response(raw: Value) -> Result<Value> {
    let obj = raw
        .as_object()
        .ok_or("app-server account/read response must be a JSON object")?;

    let requires_openai_auth = obj
        .get("requiresOpenaiAuth")
        .and_then(Value::as_bool)
        .ok_or("app-server account/read response missing boolean `requiresOpenaiAuth`")?;

    let (authenticated, auth_type, plan_type, uses_codex_managed_credentials) =
        match obj.get("account") {
            None | Some(Value::Null) => (false, None, None, None),
            Some(Value::Object(account)) => {
                let kind = account
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or("app-server account/read `account` missing string `type`")?;
                match kind {
                    "apiKey" => (true, Some("apiKey"), None, None),
                    "chatgpt" => {
                        let plan = account
                            .get("planType")
                            .and_then(Value::as_str)
                            .ok_or("app-server account/read chatgpt account missing string `planType`")?;
                        if !PLAN_TYPES.contains(&plan) {
                            return Err(format!(
                                "app-server account/read returned unrecognized planType `{plan}`"
                            )
                            .into());
                        }
                        (true, Some("chatgpt"), Some(plan), None)
                    }
                    "amazonBedrock" => {
                        let managed = account
                            .get("usesCodexManagedCredentials")
                            .and_then(Value::as_bool)
                            .ok_or("app-server account/read amazonBedrock account missing boolean `usesCodexManagedCredentials`")?;
                        (true, Some("amazonBedrock"), None, Some(managed))
                    }
                    "gcp" => (true, Some("gcp"), None, None),
                    other => {
                        return Err(format!(
                            "app-server account/read returned unrecognized account type `{other}`"
                        )
                        .into());
                    }
                }
            }
            Some(_) => {
                return Err("app-server account/read `account` must be an object or null".into());
            }
        };

    // Strict allowlist projection: omit email, userId, workspaceName, workspaceRouting,
    // tokens, and any other identifying or unknown fields.
    let sanitized = json!({
        "authenticated": authenticated,
        "authType": auth_type,
        "planType": plan_type,
        "requiresOpenaiAuth": requires_openai_auth,
        "usesCodexManagedCredentials": uses_codex_managed_credentials,
    });

    if !ACCOUNT_READ_RESPONSE.accepts(&sanitized) {
        return Err("app-server account/read sanitized response failed shape check".into());
    }

    Ok(sanitized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn mock_server(script: &str) -> Command {
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args(["-u", "-B", "-c", script]);
        cmd
    }

    fn fast_config() -> Config {
        Config {
            timeout: Duration::from_secs(3),
            shutdown_timeout: Duration::from_secs(1),
            ..Config::default()
        }
    }

    #[test]
    fn sanitizes_all_account_variants_and_strips_identifying_fields() {
        // Signed out, no OpenAI auth required
        let signed_out = sanitize_account_response(json!({
            "account": null,
            "userId": "should-be-stripped",
            "requiresOpenaiAuth": false,
            "workspaceRouting": null,
            "accessToken": "tok-should-never-leak"
        }))
        .unwrap();
        assert_eq!(
            signed_out,
            json!({
                "authenticated": false,
                "authType": null,
                "planType": null,
                "requiresOpenaiAuth": false,
                "usesCodexManagedCredentials": null
            })
        );

        // API key
        let api_key = sanitize_account_response(json!({
            "account": { "type": "apiKey", "token": "sk-secret" },
            "userId": null,
            "requiresOpenaiAuth": true,
            "workspaceRouting": null
        }))
        .unwrap();
        assert_eq!(
            api_key,
            json!({
                "authenticated": true,
                "authType": "apiKey",
                "planType": null,
                "requiresOpenaiAuth": true,
                "usesCodexManagedCredentials": null
            })
        );

        // ChatGPT with email, userId, workspaceName, workspaceRouting, and extra tokens
        let chatgpt = sanitize_account_response(json!({
            "account": {
                "type": "chatgpt",
                "email": "private-user@example.invalid",
                "planType": "plus",
                "workspaceName": "Secret Corp",
                "idToken": "eyJ-secret"
            },
            "userId": "user-secret-123",
            "requiresOpenaiAuth": true,
            "workspaceRouting": {
                "chatgptAccountId": "acct-secret-456",
                "backendOrigin": "https://private.example.invalid",
                "accountRoutingOverride": "us"
            }
        }))
        .unwrap();
        assert_eq!(
            chatgpt,
            json!({
                "authenticated": true,
                "authType": "chatgpt",
                "planType": "plus",
                "requiresOpenaiAuth": true,
                "usesCodexManagedCredentials": null
            })
        );
        let serialized = chatgpt.to_string();
        for forbidden in [
            "private-user@example.invalid",
            "Secret Corp",
            "user-secret-123",
            "acct-secret-456",
            "private.example.invalid",
            "eyJ-secret",
            "email",
            "userId",
            "workspaceName",
            "workspaceRouting",
        ] {
            assert!(!serialized.contains(forbidden), "leaked {forbidden}");
        }

        // Amazon Bedrock
        let bedrock = sanitize_account_response(json!({
            "account": {
                "type": "amazonBedrock",
                "usesCodexManagedCredentials": true,
                "accessKeyId": "AKIA-SECRET"
            },
            "userId": null,
            "requiresOpenaiAuth": false,
            "workspaceRouting": null
        }))
        .unwrap();
        assert_eq!(
            bedrock,
            json!({
                "authenticated": true,
                "authType": "amazonBedrock",
                "planType": null,
                "requiresOpenaiAuth": false,
                "usesCodexManagedCredentials": true
            })
        );

        // GCP
        let gcp = sanitize_account_response(json!({
            "account": { "type": "gcp" },
            "userId": null,
            "requiresOpenaiAuth": false,
            "workspaceRouting": null
        }))
        .unwrap();
        assert_eq!(
            gcp,
            json!({
                "authenticated": true,
                "authType": "gcp",
                "planType": null,
                "requiresOpenaiAuth": false,
                "usesCodexManagedCredentials": null
            })
        );
    }

    #[test]
    fn rejects_malformed_account_responses() {
        for bad in [
            json!("not-an-object"),
            json!({"account": null}),
            json!({"account": null, "requiresOpenaiAuth": "yes"}),
            json!({"account": "bad", "requiresOpenaiAuth": true}),
            json!({"account": {}, "requiresOpenaiAuth": true}),
            json!({"account": {"type": "oauthSecret"}, "requiresOpenaiAuth": true}),
            json!({"account": {"type": "chatgpt"}, "requiresOpenaiAuth": true}),
            json!({"account": {"type": "chatgpt", "planType": "custom-email@x"}, "requiresOpenaiAuth": true}),
            json!({"account": {"type": "amazonBedrock"}, "requiresOpenaiAuth": false}),
            json!({"account": {"type": "amazonBedrock", "usesCodexManagedCredentials": "true"}, "requiresOpenaiAuth": false}),
        ] {
            assert!(
                sanitize_account_response(bad.clone()).is_err(),
                "expected error for {bad}"
            );
        }
    }

    #[test]
    fn sends_refresh_token_false_and_propagates_rpc_errors() {
        let script = r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({
            "id": msg["id"],
            "result": {
                "userAgent": "codex/0.179.0",
                "codexHome": "/tmp/codex-home",
                "platformFamily": "unix",
                "platformOs": "macos"
            }
        }), flush=True)
    elif method == "initialized":
        continue
    elif method == "account/read":
        params = msg.get("params")
        if params != {"refreshToken": False}:
            print(json.dumps({
                "id": msg["id"],
                "error": {"code": -32602, "message": f"unexpected params: {params}"}
            }), flush=True)
            continue
        print(json.dumps({
            "id": msg["id"],
            "result": {
                "account": {
                    "type": "chatgpt",
                    "email": "mock-secret@example.invalid",
                    "planType": "pro",
                    "workspaceName": "Mock Workspace"
                },
                "userId": "user-mock-secret",
                "requiresOpenaiAuth": True,
                "workspaceRouting": {
                    "chatgptAccountId": "acct-mock-secret",
                    "backendOrigin": "https://mock.example.invalid",
                    "accountRoutingOverride": "NO_CONSTRAINT"
                }
            }
        }), flush=True)
"#;

        let res = read_with_command(mock_server(script), fast_config()).unwrap();
        assert_eq!(
            res,
            json!({
                "authenticated": true,
                "authType": "chatgpt",
                "planType": "pro",
                "requiresOpenaiAuth": true,
                "usesCodexManagedCredentials": null
            })
        );

        let err_script = r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({
            "id": msg["id"],
            "result": {
                "userAgent": "codex/0.179.0",
                "codexHome": "/tmp/codex-home",
                "platformFamily": "unix",
                "platformOs": "macos"
            }
        }), flush=True)
    elif method == "initialized":
        continue
    elif method == "account/read":
        print(json.dumps({
            "id": msg["id"],
            "error": {"code": -32603, "message": "account read unavailable"}
        }), flush=True)
"#;

        let err = read_with_command(mock_server(err_script), fast_config()).unwrap_err();
        assert!(err.to_string().contains("account read unavailable"));
    }
}
