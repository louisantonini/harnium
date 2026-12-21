use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, codex_stdio_command,
};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

const RATE_LIMIT_WINDOW: Shape = Shape::Object(&[
    ("usedPercent", Shape::Integer),
    ("windowDurationMins", Shape::Nullable(&Shape::Integer)),
    ("resetsAt", Shape::Nullable(&Shape::Integer)),
]);

const CREDITS_SNAPSHOT: Shape = Shape::Object(&[
    ("hasCredits", Shape::Boolean),
    ("unlimited", Shape::Boolean),
    ("balance", Shape::Nullable(&Shape::String)),
]);

const SPEND_CONTROL_LIMIT_SNAPSHOT: Shape = Shape::Object(&[
    ("unit", Shape::String),
    ("limit", Shape::String),
    ("used", Shape::String),
    ("remainingPercent", Shape::Integer),
    ("resetsAt", Shape::Integer),
]);

const RATE_LIMIT_SNAPSHOT: Shape = Shape::Object(&[
    ("limitId", Shape::Nullable(&Shape::String)),
    ("limitName", Shape::Nullable(&Shape::String)),
    ("normalModelSlug", Shape::Nullable(&Shape::String)),
    ("primary", Shape::Nullable(&RATE_LIMIT_WINDOW)),
    ("secondary", Shape::Nullable(&RATE_LIMIT_WINDOW)),
    ("credits", Shape::Nullable(&CREDITS_SNAPSHOT)),
    (
        "individualLimit",
        Shape::Nullable(&SPEND_CONTROL_LIMIT_SNAPSHOT),
    ),
    ("spendControlReached", Shape::Nullable(&Shape::Boolean)),
    ("planType", Shape::Nullable(&Shape::String)),
    ("rateLimitReachedType", Shape::Nullable(&Shape::String)),
]);

const RATE_LIMIT_RESET_CREDIT: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("resetType", Shape::String),
    ("status", Shape::String),
    ("grantedAt", Shape::Integer),
    ("expiresAt", Shape::Nullable(&Shape::Integer)),
    ("title", Shape::Nullable(&Shape::String)),
    ("description", Shape::Nullable(&Shape::String)),
]);

const RATE_LIMIT_RESET_CREDITS_ARRAY: Shape = Shape::Array(&RATE_LIMIT_RESET_CREDIT);

const RATE_LIMIT_RESET_CREDITS_SUMMARY: Shape = Shape::Object(&[
    ("availableCount", Shape::Integer),
    ("credits", Shape::Nullable(&RATE_LIMIT_RESET_CREDITS_ARRAY)),
]);

const RATE_LIMITS_MAP: Shape = Shape::Object(&[]);

const ACCOUNT_RATE_LIMITS_RESPONSE: Shape = Shape::Object(&[
    ("ordinaryUsageAllowed", Shape::Nullable(&Shape::Boolean)),
    ("rateLimits", RATE_LIMIT_SNAPSHOT),
    ("rateLimitsByLimitId", Shape::Nullable(&RATE_LIMITS_MAP)),
    (
        "rateLimitResetCredits",
        Shape::Nullable(&RATE_LIMIT_RESET_CREDITS_SUMMARY),
    ),
    ("accountId", Shape::Nullable(&Shape::String)),
    ("rateLimitUpsell", Shape::Nullable(&Shape::Any)),
]);

const APP_SERVER_READ: &Implementation = &Implementation {
    id: "app-server",
    mechanism: crate::core::Mechanism::Stdio,
    custom: false,
    target: Target::Library(read),
};

fn read_args() -> Vec<Arg> {
    vec![
        option("project", "DIR")
            .help("Optional project directory used as the App Server working directory"),
        flag("exclude-reset-credit-details")
            .help("Omit detailed reset credit entries from the rate limits response"),
        flag("supports-luna-reserve")
            .help("Advertise Luna reserve capability in the account/rateLimits/read request"),
    ]
}

pub const BINDINGS: &[Binding] = &[Binding::new(
    "protocol.account.rate_limits.read",
    "Read current account rate limit snapshots via disposable stdio App Server",
    "client->server account/rateLimits/read · app-server-protocol/src/protocol/common.rs#ClientRequest::GetAccountRateLimits",
    APP_SERVER_READ,
)
.bind(Contract::read(
    "app-server account rate-limits",
    read_args,
    ACCOUNT_RATE_LIMITS_RESPONSE,
))];

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReadQuery {
    project: Option<PathBuf>,
    exclude_reset_credit_details: bool,
    supports_luna_reserve: bool,
}

impl ReadQuery {
    fn from_matches(args: &ArgMatches) -> Result<Self> {
        let project = parse_optional_project(args)?;
        let exclude_reset_credit_details = args.get_flag("exclude-reset-credit-details");
        let supports_luna_reserve = args.get_flag("supports-luna-reserve");
        Ok(Self {
            project,
            exclude_reset_credit_details,
            supports_luna_reserve,
        })
    }

    fn to_rpc_params(&self) -> Option<Value> {
        let mut map = Map::new();
        if self.exclude_reset_credit_details {
            map.insert("excludeResetCreditDetails".into(), Value::Bool(true));
        }
        if self.supports_luna_reserve {
            map.insert("supportsLunaReserve".into(), Value::Bool(true));
        }
        if map.is_empty() {
            None
        } else {
            Some(Value::Object(map))
        }
    }
}

pub fn read(args: &ArgMatches) -> Result<Output> {
    let query = ReadQuery::from_matches(args)?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    if let Some(project) = &query.project {
        cmd.current_dir(project);
    }
    let response = read_with_command(cmd, Config::default(), &query)?;
    Ok(Output::Json(response))
}

fn read_with_command(command: Command, config: Config, query: &ReadQuery) -> Result<Value> {
    let params = query.to_rpc_params();
    with_app_server(command, config, |client| {
        let raw = client.request_raw("account/rateLimits/read", params)?;
        validate_response(raw)
    })
}

fn with_app_server<F>(command: Command, config: Config, op: F) -> Result<Value>
where
    F: FnOnce(&mut AppServerClient) -> Result<Value>,
{
    let mut client = AppServerClient::connect(command, config)?;
    let value = op(&mut client)?;
    client.shutdown()?;
    Ok(value)
}

fn parse_optional_project(args: &ArgMatches) -> Result<Option<PathBuf>> {
    let Some(raw) = args.get_one::<String>("project") else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err("expected non-empty --project directory".into());
    }
    let canonical = Path::new(raw)
        .canonicalize()
        .map_err(|_| "project directory does not exist or cannot be resolved")?;
    if !canonical.is_dir() {
        return Err("expected --project to be a directory".into());
    }
    if canonical.to_str().is_none() {
        return Err("expected UTF-8 --project path".into());
    }
    Ok(Some(canonical))
}

fn validate_response(raw: Value) -> Result<Value> {
    let obj = raw
        .as_object()
        .ok_or("account/rateLimits/read response must be a JSON object")?;

    match obj.get("ordinaryUsageAllowed") {
        Some(Value::Null | Value::Bool(_)) => {}
        _ => {
            return Err(
                "account/rateLimits/read response missing nullable boolean `ordinaryUsageAllowed`"
                    .into(),
            );
        }
    }

    let rate_limits = obj
        .get("rateLimits")
        .ok_or("account/rateLimits/read response missing `rateLimits`")?;
    validate_snapshot(rate_limits, "rateLimits")?;

    match obj.get("rateLimitsByLimitId") {
        Some(Value::Null) => {}
        Some(Value::Object(map)) => {
            for (limit_id, snapshot) in map {
                if limit_id.is_empty() {
                    return Err(
                        "account/rateLimits/read `rateLimitsByLimitId` keys must be non-empty"
                            .into(),
                    );
                }
                validate_snapshot(snapshot, &format!("rateLimitsByLimitId.{limit_id}"))?;
            }
        }
        _ => {
            return Err(
                "account/rateLimits/read response missing nullable object `rateLimitsByLimitId`"
                    .into(),
            );
        }
    }

    match obj.get("rateLimitResetCredits") {
        Some(Value::Null) => {}
        Some(summary) => validate_reset_credits_summary(summary)?,
        None => {
            return Err(
                "account/rateLimits/read response missing nullable `rateLimitResetCredits`".into(),
            );
        }
    }

    match obj.get("accountId") {
        Some(Value::Null | Value::String(_)) => {}
        _ => {
            return Err(
                "account/rateLimits/read response missing nullable string `accountId`".into(),
            );
        }
    }

    if !obj.contains_key("rateLimitUpsell") {
        return Err("account/rateLimits/read response missing `rateLimitUpsell`".into());
    }

    if !ACCOUNT_RATE_LIMITS_RESPONSE.accepts(&raw) {
        return Err("account/rateLimits/read response does not match expected schema".into());
    }

    Ok(raw)
}

fn validate_snapshot(value: &Value, path: &str) -> Result<()> {
    let obj = value
        .as_object()
        .ok_or_else(|| format!("account/rateLimits/read `{path}` must be an object"))?;

    for key in [
        "limitId",
        "limitName",
        "normalModelSlug",
        "planType",
        "rateLimitReachedType",
    ] {
        match obj.get(key) {
            Some(Value::Null | Value::String(_)) => {}
            _ => {
                return Err(format!(
                    "account/rateLimits/read `{path}` missing nullable string `{key}`"
                )
                .into());
            }
        }
    }

    match obj.get("spendControlReached") {
        Some(Value::Null | Value::Bool(_)) => {}
        _ => {
            return Err(format!(
                "account/rateLimits/read `{path}` missing nullable boolean `spendControlReached`"
            )
            .into());
        }
    }

    for key in ["primary", "secondary"] {
        match obj.get(key) {
            Some(Value::Null) => {}
            Some(win) => validate_window(win, &format!("{path}.{key}"))?,
            None => {
                return Err(format!(
                    "account/rateLimits/read `{path}` missing nullable window `{key}`"
                )
                .into());
            }
        }
    }

    match obj.get("credits") {
        Some(Value::Null) => {}
        Some(credits) => {
            if !CREDITS_SNAPSHOT.accepts(credits) {
                return Err(
                    format!("account/rateLimits/read `{path}.credits` has invalid shape").into(),
                );
            }
        }
        None => {
            return Err(
                format!("account/rateLimits/read `{path}` missing nullable `credits`").into(),
            );
        }
    }

    match obj.get("individualLimit") {
        Some(Value::Null) => {}
        Some(limit) => {
            if !SPEND_CONTROL_LIMIT_SNAPSHOT.accepts(limit) {
                return Err(format!(
                    "account/rateLimits/read `{path}.individualLimit` has invalid shape"
                )
                .into());
            }
        }
        None => {
            return Err(format!(
                "account/rateLimits/read `{path}` missing nullable `individualLimit`"
            )
            .into());
        }
    }

    Ok(())
}

fn validate_window(value: &Value, path: &str) -> Result<()> {
    if !RATE_LIMIT_WINDOW.accepts(value) {
        return Err(format!("account/rateLimits/read `{path}` has invalid window shape").into());
    }
    Ok(())
}

fn validate_reset_credits_summary(value: &Value) -> Result<()> {
    let obj = value
        .as_object()
        .ok_or("account/rateLimits/read `rateLimitResetCredits` must be an object")?;
    let available = obj.get("availableCount").and_then(Value::as_i64).ok_or(
        "account/rateLimits/read `rateLimitResetCredits` missing integer `availableCount`",
    )?;
    if available < 0 {
        return Err(
            "account/rateLimits/read `rateLimitResetCredits.availableCount` must be non-negative"
                .into(),
        );
    }
    match obj.get("credits") {
        Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for (idx, item) in items.iter().enumerate() {
                if !RATE_LIMIT_RESET_CREDIT.accepts(item) {
                    return Err(format!(
                        "account/rateLimits/read `rateLimitResetCredits.credits[{idx}]` has invalid shape"
                    )
                    .into());
                }
                let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
                if id.is_empty() {
                    return Err(format!(
                        "account/rateLimits/read `rateLimitResetCredits.credits[{idx}].id` must be non-empty"
                    )
                    .into());
                }
            }
        }
        _ => {
            return Err(
                "account/rateLimits/read `rateLimitResetCredits` missing nullable array `credits`"
                    .into(),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn parse_matches(argv: &[&str]) -> ArgMatches {
        let contract = BINDINGS[0].contract.expect("account rate-limits contract");
        contract
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server account rate-limits").chain(argv.iter().copied()),
            )
            .expect("valid CLI args")
    }

    fn sample_snapshot(limit_id: &str, used_percent: i64) -> Value {
        json!({
            "limitId": limit_id,
            "limitName": null,
            "normalModelSlug": null,
            "primary": {
                "usedPercent": used_percent,
                "windowDurationMins": 300,
                "resetsAt": 1735689720
            },
            "secondary": {
                "usedPercent": 12,
                "windowDurationMins": 10080,
                "resetsAt": 1735776000
            },
            "credits": {
                "hasCredits": false,
                "unlimited": false,
                "balance": null
            },
            "individualLimit": null,
            "spendControlReached": false,
            "planType": "pro",
            "rateLimitReachedType": null
        })
    }

    fn sample_response() -> Value {
        let primary = sample_snapshot("codex", 42);
        json!({
            "ordinaryUsageAllowed": true,
            "rateLimits": primary,
            "rateLimitsByLimitId": {
                "codex": sample_snapshot("codex", 42),
                "codex_other": sample_snapshot("codex_other", 88)
            },
            "rateLimitResetCredits": {
                "availableCount": 1,
                "credits": [
                    {
                        "id": "credit-1",
                        "resetType": "codexRateLimits",
                        "status": "available",
                        "grantedAt": 1781654400,
                        "expiresAt": 1784246400,
                        "title": "Full reset",
                        "description": "Ready to redeem"
                    }
                ]
            },
            "accountId": "account-123",
            "rateLimitUpsell": null
        })
    }

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-codex-rate-limits-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn builds_default_and_flagged_rpc_params() {
        let empty = ReadQuery::from_matches(&parse_matches(&[])).unwrap();
        assert_eq!(empty.to_rpc_params(), None);

        let full = ReadQuery::from_matches(&parse_matches(&[
            "--exclude-reset-credit-details",
            "--supports-luna-reserve",
        ]))
        .unwrap();
        assert_eq!(
            full.to_rpc_params(),
            Some(json!({
                "excludeResetCreditDetails": true,
                "supportsLunaReserve": true,
            }))
        );
    }

    #[test]
    fn rejects_invalid_project_arguments() {
        for bad_args in [
            vec!["--project", ""],
            vec!["--project", "/nonexistent/harnctl/rate-limits/dir"],
        ] {
            let matches = parse_matches(&bad_args);
            assert!(
                ReadQuery::from_matches(&matches).is_err(),
                "expected error for {bad_args:?}"
            );
        }

        let dir = temp_dir("file-project");
        let file = dir.join("not-a-dir.txt");
        fs::write(&file, "x").unwrap();
        let file_str = file.to_string_lossy().to_string();
        let matches = parse_matches(&["--project", &file_str]);
        assert!(ReadQuery::from_matches(&matches).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validates_response_and_rejects_malformed_shapes() {
        let valid = sample_response();
        assert!(validate_response(valid.clone()).is_ok());

        // Minimal nullable fields still pass
        let minimal = json!({
            "ordinaryUsageAllowed": null,
            "rateLimits": {
                "limitId": null,
                "limitName": null,
                "normalModelSlug": null,
                "primary": null,
                "secondary": null,
                "credits": null,
                "individualLimit": null,
                "spendControlReached": null,
                "planType": null,
                "rateLimitReachedType": null
            },
            "rateLimitsByLimitId": null,
            "rateLimitResetCredits": null,
            "accountId": null,
            "rateLimitUpsell": null
        });
        assert!(validate_response(minimal).is_ok());

        // Missing rateLimits rejected
        let mut missing_rl = valid.clone();
        missing_rl.as_object_mut().unwrap().remove("rateLimits");
        assert!(validate_response(missing_rl).is_err());

        // Empty limitId key in rateLimitsByLimitId rejected
        let mut empty_key = valid.clone();
        empty_key["rateLimitsByLimitId"] = json!({"": sample_snapshot("codex", 10)});
        assert!(validate_response(empty_key).is_err());

        // Negative availableCount rejected
        let mut neg_credits = valid.clone();
        neg_credits["rateLimitResetCredits"]["availableCount"] = json!(-1);
        assert!(validate_response(neg_credits).is_err());

        // Empty reset credit id rejected
        let mut empty_credit_id = valid.clone();
        empty_credit_id["rateLimitResetCredits"]["credits"][0]["id"] = json!("");
        assert!(validate_response(empty_credit_id).is_err());

        // Non-integer usedPercent rejected
        let mut bad_window = valid;
        bad_window["rateLimits"]["primary"]["usedPercent"] = json!("42%");
        assert!(validate_response(bad_window).is_err());
    }

    #[test]
    fn mock_app_server_round_trip_and_error_handling() {
        let dir = temp_dir("mock-rpc");
        let script = dir.join("mock_server.py");
        fs::write(
            &script,
            r#"import json, sys

for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
        sys.stdout.write(json.dumps({
            "id": req_id,
            "result": {
                "userAgent": "codex-mock/0.179.0",
                "codexHome": "/tmp/mock",
                "platformFamily": "unix",
                "platformOs": "macos"
            }
        }) + "\n")
        sys.stdout.flush()
    elif method == "initialized":
        continue
    elif method == "account/rateLimits/read":
        params = msg.get("params") or {}
        if params.get("supportsLunaReserve"):
            sys.stdout.write(json.dumps({
                "id": req_id,
                "error": {"code": -32600, "message": "codex account authentication required to read rate limits"}
            }) + "\n")
            sys.stdout.flush()
            continue
        credits = None if params.get("excludeResetCreditDetails") else [
            {
                "id": "credit-1",
                "resetType": "codexRateLimits",
                "status": "available",
                "grantedAt": 1781654400,
                "expiresAt": None,
                "title": "Reset",
                "description": None
            }
        ]
        snapshot = {
            "limitId": "codex",
            "limitName": None,
            "normalModelSlug": None,
            "primary": {"usedPercent": 25, "windowDurationMins": 300, "resetsAt": 1735689720},
            "secondary": None,
            "credits": {"hasCredits": False, "unlimited": False, "balance": None},
            "individualLimit": None,
            "spendControlReached": False,
            "planType": "pro",
            "rateLimitReachedType": None
        }
        sys.stdout.write(json.dumps({
            "id": req_id,
            "result": {
                "ordinaryUsageAllowed": True,
                "rateLimits": snapshot,
                "rateLimitsByLimitId": {"codex": snapshot},
                "rateLimitResetCredits": {"availableCount": 1, "credits": credits},
                "accountId": "account-mock",
                "rateLimitUpsell": None
            }
        }) + "\n")
        sys.stdout.flush()
"#,
        )
        .unwrap();

        let cfg = Config {
            timeout: Duration::from_secs(5),
            shutdown_timeout: Duration::from_secs(2),
            ..Config::default()
        };

        // Default read returns detailed reset credits
        let q_default = ReadQuery {
            project: None,
            exclude_reset_credit_details: false,
            supports_luna_reserve: false,
        };
        let mut cmd1 = Command::new("python3");
        cmd1.args(["-B", script.to_str().unwrap()]);
        let res1 = read_with_command(cmd1, cfg.clone(), &q_default).unwrap();
        assert_eq!(res1["accountId"], "account-mock");
        assert_eq!(res1["rateLimits"]["primary"]["usedPercent"], 25);
        assert_eq!(
            res1["rateLimitResetCredits"]["credits"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // --exclude-reset-credit-details passes flag through and preserves null credits
        let q_no_details = ReadQuery {
            exclude_reset_credit_details: true,
            ..q_default.clone()
        };
        let mut cmd2 = Command::new("python3");
        cmd2.args(["-B", script.to_str().unwrap()]);
        let res2 = read_with_command(cmd2, cfg.clone(), &q_no_details).unwrap();
        assert_eq!(res2["rateLimitResetCredits"]["availableCount"], 1);
        assert_eq!(res2["rateLimitResetCredits"]["credits"], Value::Null);

        // Server RPC error surfaces cleanly
        let q_err = ReadQuery {
            supports_luna_reserve: true,
            ..q_default
        };
        let mut cmd_err = Command::new("python3");
        cmd_err.args(["-B", script.to_str().unwrap()]);
        assert!(read_with_command(cmd_err, cfg, &q_err).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
