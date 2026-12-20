use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::Arg;
use serde_json::{Value, json};

const IMPLEMENTATION: &Implementation = &Implementation {
    id: "inspector",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: true,
    target: Target::Socket(include_str!("account_usage.js")),
};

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
    ("details_observed", Shape::Boolean),
    ("status", Shape::String),
    ("status_known", Shape::Boolean),
    ("rate_limit_type", Shape::Nullable(&Shape::String)),
    ("rate_limit_type_known", Shape::Nullable(&Shape::Boolean)),
    ("utilization", Shape::Nullable(&Shape::Any)),
    ("resets_at", Shape::Nullable(&Shape::Integer)),
    ("is_using_overage", Shape::Boolean),
    ("fallback_available", Shape::Boolean),
    ("overage_status", Shape::Nullable(&Shape::String)),
    ("overage_status_known", Shape::Nullable(&Shape::Boolean)),
    ("overage_resets_at", Shape::Nullable(&Shape::Integer)),
    ("overage_disabled_reason", Shape::Nullable(&Shape::String)),
    ("overage_scope", Shape::Nullable(&Shape::String)),
    ("daily_cap_paused", Shape::Boolean),
    ("grace_active", Shape::Boolean),
    ("extra", Shape::Object(&[])),
    ("omitted_fields", Shape::Array(&Shape::String)),
    ("turn_active", Shape::Boolean),
]);

fn target() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("instance", "ID"),
    ]
}

pub const INSPECT: Binding = Binding::new(
    "account.usage",
    "Read runtime account usage allowance and rate-limit status without triggering API requests (experimental)",
    "Claude TUI · claudeAiLimits and turn.getSnapshot",
    IMPLEMENTATION,
)
.bind(Contract::read("runtime inspect account.usage", target, SHAPE));

pub fn handles(op: &Binding) -> bool {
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
    let details_observed = value["details_observed"].as_bool().unwrap_or(false);
    let status = value["status"].as_str().unwrap_or("");
    let status_known = value["status_known"].as_bool().unwrap_or(false);
    let rate_limit_type = value["rate_limit_type"].as_str();
    let rate_limit_type_known = value["rate_limit_type_known"].as_bool();
    let utilization = &value["utilization"];
    let resets_at = value["resets_at"].as_i64();
    let is_using_overage = value["is_using_overage"].as_bool().unwrap_or(false);
    let fallback_available = value["fallback_available"].as_bool().unwrap_or(false);
    let overage_status = value["overage_status"].as_str();
    let overage_status_known = value["overage_status_known"].as_bool();
    let overage_resets_at = value["overage_resets_at"].as_i64();
    let overage_disabled_reason = value["overage_disabled_reason"].as_str();
    let overage_scope = value["overage_scope"].as_str();
    let daily_cap_paused = value["daily_cap_paused"].as_bool().unwrap_or(false);
    let grace_active = value["grace_active"].as_bool().unwrap_or(false);
    let extra_non_empty = value["extra"].as_object().is_some_and(|o| !o.is_empty());
    let omitted_non_empty = value["omitted_fields"]
        .as_array()
        .is_some_and(|a| !a.is_empty());

    if status.is_empty() || status.trim() != status {
        return Err("invalid account usage allowance status".into());
    }
    if status_known != KNOWN_STATUSES.contains(&status) {
        return Err("inconsistent account usage status classification".into());
    }
    match (rate_limit_type, rate_limit_type_known) {
        (None, None) => {}
        (Some(rlt), Some(known))
            if !rlt.is_empty()
                && rlt.trim() == rlt
                && known == KNOWN_RATE_LIMIT_TYPES.contains(&rlt) => {}
        _ => return Err("inconsistent account usage rate limit type classification".into()),
    }
    if !utilization.is_null() {
        let Some(u) = utilization.as_f64() else {
            return Err("invalid account usage utilization type".into());
        };
        if !u.is_finite() || u < 0.0 {
            return Err("negative or non-finite account usage utilization".into());
        }
    }
    if let Some(ts) = resets_at
        && ts < 0
    {
        return Err("invalid account usage reset timestamp".into());
    }
    match (overage_status, overage_status_known) {
        (None, None) => {}
        (Some(os), Some(known))
            if !os.is_empty() && os.trim() == os && known == KNOWN_STATUSES.contains(&os) => {}
        _ => return Err("inconsistent account usage overage status classification".into()),
    }
    if let Some(ots) = overage_resets_at
        && ots < 0
    {
        return Err("invalid account usage overage reset timestamp".into());
    }
    if overage_disabled_reason.is_some_and(|s| s.is_empty() || s.trim() != s) {
        return Err("invalid account usage overage disabled reason".into());
    }
    if overage_scope.is_some_and(|s| s.is_empty() || s.trim() != s) {
        return Err("invalid account usage overage scope".into());
    }

    match (allowance_status, details_observed) {
        ("observed", true) => {}
        ("default", false) => {
            if status != "allowed"
                || rate_limit_type.is_some()
                || !utilization.is_null()
                || resets_at.is_some()
                || is_using_overage
                || fallback_available
                || overage_status.is_some()
                || overage_resets_at.is_some()
                || overage_disabled_reason.is_some()
                || overage_scope.is_some()
                || daily_cap_paused
                || grace_active
                || extra_non_empty
                || omitted_non_empty
            {
                return Err("inconsistent default account usage payload".into());
            }
        }
        _ => return Err("invalid account usage allowance_status".into()),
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

    fn base_default() -> Value {
        json!({
            "allowance_status": "default",
            "details_observed": false,
            "status": "allowed",
            "status_known": true,
            "rate_limit_type": null,
            "rate_limit_type_known": null,
            "utilization": null,
            "resets_at": null,
            "is_using_overage": false,
            "fallback_available": false,
            "overage_status": null,
            "overage_status_known": null,
            "overage_resets_at": null,
            "overage_disabled_reason": null,
            "overage_scope": null,
            "daily_cap_paused": false,
            "grace_active": false,
            "extra": {},
            "omitted_fields": [],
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
    fn validates_default_observed_zero_fractional_and_unknown_payloads() {
        assert!(validate(base_default()).is_ok());

        let zero_allowed = json!({
            "allowance_status": "observed",
            "details_observed": true,
            "status": "allowed",
            "status_known": true,
            "rate_limit_type": "five_hour",
            "rate_limit_type_known": true,
            "utilization": 0,
            "resets_at": 0,
            "is_using_overage": false,
            "fallback_available": false,
            "overage_status": null,
            "overage_status_known": null,
            "overage_resets_at": null,
            "overage_disabled_reason": null,
            "overage_scope": null,
            "daily_cap_paused": false,
            "grace_active": false,
            "extra": {},
            "omitted_fields": [],
            "turn_active": false,
        });
        assert!(validate(zero_allowed).is_ok());

        let observed_warning = json!({
            "allowance_status": "observed",
            "details_observed": true,
            "status": "allowed_warning",
            "status_known": true,
            "rate_limit_type": "seven_day",
            "rate_limit_type_known": true,
            "utilization": 0.425,
            "resets_at": 1900500000,
            "is_using_overage": false,
            "fallback_available": false,
            "overage_status": "allowed",
            "overage_status_known": true,
            "overage_resets_at": 1901000000,
            "overage_disabled_reason": null,
            "overage_scope": null,
            "daily_cap_paused": false,
            "grace_active": false,
            "extra": { "newServerHint": "ok" },
            "omitted_fields": [],
            "turn_active": false,
        });
        assert!(validate(observed_warning).is_ok());

        let observed_unknown = json!({
            "allowance_status": "observed",
            "details_observed": true,
            "status": "throttled",
            "status_known": false,
            "rate_limit_type": "yearly",
            "rate_limit_type_known": false,
            "utilization": 1.0,
            "resets_at": 1900000000,
            "is_using_overage": false,
            "fallback_available": false,
            "overage_status": "future_overage",
            "overage_status_known": false,
            "overage_resets_at": null,
            "overage_disabled_reason": "out_of_credits",
            "overage_scope": "org",
            "daily_cap_paused": false,
            "grace_active": false,
            "extra": {},
            "omitted_fields": ["internalCallback"],
            "turn_active": true,
        });
        assert!(validate(observed_unknown).is_ok());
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

        // Default with non-allowed status
        let mut bad = base_default();
        bad["status"] = json!("rejected");
        assert!(validate(bad).is_err());

        // Default with utilization
        let mut bad = base_default();
        bad["utilization"] = json!(0.5);
        assert!(validate(bad).is_err());

        // Mismatched details_observed
        let mut bad = base_default();
        bad["details_observed"] = json!(true);
        assert!(validate(bad).is_err());

        // Inconsistent status_known
        let mut bad = base_default();
        bad["allowance_status"] = json!("observed");
        bad["details_observed"] = json!(true);
        bad["status"] = json!("bogus");
        bad["status_known"] = json!(true);
        assert!(validate(bad).is_err());

        // Inconsistent rate_limit_type_known
        let mut bad = base_default();
        bad["allowance_status"] = json!("observed");
        bad["details_observed"] = json!(true);
        bad["rate_limit_type"] = json!("yearly");
        bad["rate_limit_type_known"] = json!(true);
        assert!(validate(bad).is_err());

        // Negative utilization
        let mut bad = base_default();
        bad["allowance_status"] = json!("observed");
        bad["details_observed"] = json!(true);
        bad["utilization"] = json!(-0.1);
        assert!(validate(bad).is_err());
    }
}
