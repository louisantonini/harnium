use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::Arg;
use serde_json::{Value, json};

const ROUTES: &[Implementation] = &[Implementation {
    id: "inspector",
    interface: "Bun inspector over private Unix socket",
    custom: true,
    target: Target::Socket(include_str!("account_usage.js")),
    tested: None,
}
.tested_on(
    "2.1.332",
    "tests/claude_account_usage.py",
    "opt-in interactive TUI read-only runtime account usage allowance inspection",
)];

const KNOWN_STATUSES: [&str; 3] = ["allowed", "allowed_warning", "rejected"];
const KNOWN_RATE_LIMIT_TYPES: [&str; 6] = [
    "five_hour",
    "seven_day",
    "seven_day_opus",
    "seven_day_sonnet",
    "seven_day_overage_included",
    "overage",
];

pub const SHAPE: Shape = Shape::Object(&[
    ("allowance_status", Shape::String),
    ("status", Shape::Nullable(&Shape::String)),
    ("rate_limit_type", Shape::Nullable(&Shape::String)),
    ("utilization_percent", Shape::Nullable(&Shape::Integer)),
    ("resets_at", Shape::Nullable(&Shape::Integer)),
    ("is_using_overage", Shape::Boolean),
    ("fallback_available", Shape::Boolean),
    ("overage_status", Shape::Nullable(&Shape::String)),
    ("overage_resets_at", Shape::Nullable(&Shape::Integer)),
    ("overage_disabled_reason", Shape::Nullable(&Shape::String)),
    ("overage_scope", Shape::Nullable(&Shape::String)),
    ("daily_cap_paused", Shape::Boolean),
    ("grace_active", Shape::Boolean),
    ("turn_active", Shape::Boolean),
]);

fn target() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("instance", "ID"),
    ]
}

pub const INSPECT: Operation = Operation::new(
    "account.usage",
    "Read runtime account usage allowance and rate-limit status without triggering API requests (experimental)",
    "Claude TUI · claudeAiLimits and turn.getSnapshot",
    ROUTES,
)
.bind(Contract::read("runtime inspect account.usage", target, SHAPE));

pub fn handles(op: &Operation) -> bool {
    op.name == INSPECT.name
}

fn validate(value: Value) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !SHAPE.accepts(&value) {
        return Err("unexpected live account usage payload".into());
    }

    let allowance_status = value["allowance_status"].as_str().unwrap_or("");
    let status = value["status"].as_str();
    let rate_limit_type = value["rate_limit_type"].as_str();
    let utilization_percent = value["utilization_percent"].as_i64();
    let resets_at = value["resets_at"].as_i64();
    let is_using_overage = value["is_using_overage"].as_bool().unwrap_or(false);
    let fallback_available = value["fallback_available"].as_bool().unwrap_or(false);
    let overage_status = value["overage_status"].as_str();
    let overage_resets_at = value["overage_resets_at"].as_i64();
    let overage_disabled_reason = value["overage_disabled_reason"].as_str();
    let overage_scope = value["overage_scope"].as_str();
    let daily_cap_paused = value["daily_cap_paused"].as_bool().unwrap_or(false);
    let grace_active = value["grace_active"].as_bool().unwrap_or(false);

    if let Some(s) = status
        && !KNOWN_STATUSES.contains(&s)
    {
        return Err("unknown account usage allowance status".into());
    }
    if let Some(rlt) = rate_limit_type
        && !KNOWN_RATE_LIMIT_TYPES.contains(&rlt)
    {
        return Err("unknown account usage rate limit type".into());
    }
    if let Some(u) = utilization_percent
        && u < 0
    {
        return Err("negative account usage utilization".into());
    }
    if let Some(ts) = resets_at
        && ts <= 0
    {
        return Err("invalid account usage reset timestamp".into());
    }
    if let Some(os) = overage_status
        && !KNOWN_STATUSES.contains(&os)
    {
        return Err("unknown account usage overage status".into());
    }
    if let Some(ots) = overage_resets_at
        && ots <= 0
    {
        return Err("invalid account usage overage reset timestamp".into());
    }
    if overage_disabled_reason.is_some_and(|s| s.is_empty() || s.trim() != s) {
        return Err("invalid account usage overage disabled reason".into());
    }
    if overage_scope.is_some_and(|s| s.is_empty() || s.trim() != s) {
        return Err("invalid account usage overage scope".into());
    }

    match allowance_status {
        "observed" => {
            if status.is_none() {
                return Err("observed account usage missing status".into());
            }
        }
        "unavailable" => {
            if status.is_some()
                || rate_limit_type.is_some()
                || utilization_percent.is_some()
                || resets_at.is_some()
                || is_using_overage
                || fallback_available
                || overage_status.is_some()
                || overage_resets_at.is_some()
                || overage_disabled_reason.is_some()
                || overage_scope.is_some()
                || daily_cap_paused
                || grace_active
            {
                return Err("inconsistent unavailable account usage payload".into());
            }
        }
        _ => return Err("unknown account usage allowance_status".into()),
    }

    Ok(value)
}

pub fn execute(conn: &mut Inspector, script: &str) -> Result<Output> {
    let renderer = conn.renderer()?;
    let result = conn.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": renderer,
            "functionDeclaration": script,
            "returnByValue": true
        }),
    )?;
    validate(result["result"]["value"].clone()).map(Output::Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_unavailable() -> Value {
        json!({
            "allowance_status": "unavailable",
            "status": null,
            "rate_limit_type": null,
            "utilization_percent": null,
            "resets_at": null,
            "is_using_overage": false,
            "fallback_available": false,
            "overage_status": null,
            "overage_resets_at": null,
            "overage_disabled_reason": null,
            "overage_scope": null,
            "daily_cap_paused": false,
            "grace_active": false,
            "turn_active": false,
        })
    }

    #[test]
    fn contract_requires_socket_and_allows_optional_instance() {
        let parser = INSPECT.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from(["runtime inspect account.usage", "--socket", "/tmp/c.sock"])
                .is_ok()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime inspect account.usage",
                    "--socket",
                    "/tmp/c.sock",
                    "--instance",
                    "abc",
                ])
                .is_ok()
        );
        assert!(
            parser
                .try_get_matches_from(["runtime inspect account.usage"])
                .is_err()
        );
    }

    #[test]
    fn validates_unavailable_and_observed_payloads() {
        assert!(validate(base_unavailable()).is_ok());

        let observed_warning = json!({
            "allowance_status": "observed",
            "status": "allowed_warning",
            "rate_limit_type": "seven_day",
            "utilization_percent": 35,
            "resets_at": 1900500000,
            "is_using_overage": false,
            "fallback_available": false,
            "overage_status": "allowed",
            "overage_resets_at": 1901000000,
            "overage_disabled_reason": null,
            "overage_scope": null,
            "daily_cap_paused": false,
            "grace_active": false,
            "turn_active": false,
        });
        assert!(validate(observed_warning).is_ok());

        let observed_rejected = json!({
            "allowance_status": "observed",
            "status": "rejected",
            "rate_limit_type": "five_hour",
            "utilization_percent": 100,
            "resets_at": 1900000000,
            "is_using_overage": false,
            "fallback_available": false,
            "overage_status": "rejected",
            "overage_resets_at": null,
            "overage_disabled_reason": "out_of_credits",
            "overage_scope": "org",
            "daily_cap_paused": false,
            "grace_active": false,
            "turn_active": true,
        });
        assert!(validate(observed_rejected).is_ok());
    }

    #[test]
    fn rejects_error_or_inconsistent_payloads() {
        assert_eq!(
            validate(json!({"error": "ambiguous or missing interactive account usage state"}))
                .unwrap_err()
                .to_string(),
            "ambiguous or missing interactive account usage state"
        );
        assert!(validate(Value::Null).is_err());

        // Unavailable with non-null status
        let mut bad = base_unavailable();
        bad["status"] = json!("allowed");
        assert!(validate(bad).is_err());

        // Unavailable with utilization
        let mut bad = base_unavailable();
        bad["utilization_percent"] = json!(50);
        assert!(validate(bad).is_err());

        // Observed without status
        let mut bad = base_unavailable();
        bad["allowance_status"] = json!("observed");
        assert!(validate(bad).is_err());

        // Unknown status
        let mut bad = base_unavailable();
        bad["allowance_status"] = json!("observed");
        bad["status"] = json!("bogus");
        assert!(validate(bad).is_err());

        // Unknown rate limit type
        let mut bad = base_unavailable();
        bad["allowance_status"] = json!("observed");
        bad["status"] = json!("allowed");
        bad["rate_limit_type"] = json!("yearly");
        assert!(validate(bad).is_err());

        // Negative utilization
        let mut bad = base_unavailable();
        bad["allowance_status"] = json!("observed");
        bad["status"] = json!("allowed");
        bad["utilization_percent"] = json!(-1);
        assert!(validate(bad).is_err());
    }
}
