use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::Arg;
use serde_json::{Value, json};

const IMPLEMENTATION: &Implementation = &Implementation {
    id: "inspector",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: true,
    target: Target::Socket(include_str!("permission_mode.js")),
};

pub const KNOWN_MODES: &[&str] = &[
    "default",
    "manual",
    "acceptEdits",
    "plan",
    "auto",
    "dontAsk",
    "bypassPermissions",
];

const RULE_COUNTS_SHAPE: Shape = Shape::Object(&[
    ("allow", Shape::Integer),
    ("deny", Shape::Integer),
    ("ask", Shape::Integer),
    ("additional_working_directories", Shape::Integer),
    ("mcp_overrides", Shape::Integer),
]);

const RULES_SHAPE: Shape = Shape::Object(&[
    ("allow", Shape::Object(&[])),
    ("deny", Shape::Object(&[])),
    ("ask", Shape::Object(&[])),
]);

pub const SHAPE: Shape = Shape::Object(&[
    ("mode", Shape::String),
    ("mode_known", Shape::Boolean),
    ("mode_status", Shape::String),
    ("pre_plan_mode", Shape::Nullable(&Shape::String)),
    ("settings_default_mode", Shape::Nullable(&Shape::String)),
    ("bypass_available", Shape::Nullable(&Shape::Boolean)),
    ("auto_mode_available", Shape::Nullable(&Shape::Boolean)),
    (
        "auto_classifier_available",
        Shape::Nullable(&Shape::Boolean),
    ),
    ("remote_mode", Shape::Nullable(&Shape::Boolean)),
    ("rule_counts", RULE_COUNTS_SHAPE),
    ("rules", RULES_SHAPE),
    ("additional_working_directories", Shape::Object(&[])),
    ("mcp_overrides", Shape::Object(&[])),
    ("pending_approval_prompt", Shape::Boolean),
    ("pending_sandbox_request", Shape::Boolean),
    ("sandbox_request", Shape::Nullable(&Shape::Any)),
    ("extra_context", Shape::Object(&[])),
    ("omitted_fields", Shape::Array(&Shape::String)),
    ("turn_active", Shape::Boolean),
    ("overlay_active", Shape::Boolean),
]);

fn target() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("instance", "ID"),
    ]
}

pub const INSPECT: Binding = Binding::new(
    "permission.mode",
    "Read interactive TUI permission mode and permission context state without changing permissions (experimental)",
    "Claude TUI · store.getState().toolPermissionContext and turn.getSnapshot",
    IMPLEMENTATION,
)
.bind(Contract::read("runtime inspect permission.mode", target, SHAPE));

pub fn handles(op: &Binding) -> bool {
    op.name == INSPECT.name
}

fn is_non_empty_trimmed(s: &str) -> bool {
    !s.is_empty() && s.trim() == s
}

pub fn is_known_mode(mode: &str) -> bool {
    KNOWN_MODES.contains(&mode)
}

fn sum_rule_table(table: &Value, field: &str) -> Result<u64> {
    let obj = table
        .as_object()
        .ok_or_else(|| format!("invalid rules.{field}"))?;
    let mut total = 0u64;
    for entries in obj.values() {
        let arr = entries
            .as_array()
            .ok_or_else(|| format!("invalid rules.{field} entry array"))?;
        total = total
            .checked_add(arr.len() as u64)
            .ok_or("rule count overflow")?;
    }
    Ok(total)
}

fn validate(value: Value) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !SHAPE.accepts(&value) {
        return Err("unexpected live permission mode payload".into());
    }

    let mode = value["mode"].as_str().unwrap_or("");
    if !is_non_empty_trimmed(mode) {
        return Err("invalid permission mode value".into());
    }

    let expected_known = is_known_mode(mode);
    let mode_known = value["mode_known"].as_bool().unwrap_or(false);
    let mode_status = value["mode_status"].as_str().unwrap_or("");
    if mode_known != expected_known {
        return Err("inconsistent permission mode classification".into());
    }
    match (mode_known, mode_status) {
        (true, "known") | (false, "unknown") => {}
        _ => return Err("inconsistent permission mode status".into()),
    }

    for field in ["pre_plan_mode", "settings_default_mode"] {
        if let Some(s) = value[field].as_str()
            && !is_non_empty_trimmed(s)
        {
            return Err(format!("invalid {field} value").into());
        }
    }

    let counts = &value["rule_counts"];
    for field in [
        "allow",
        "deny",
        "ask",
        "additional_working_directories",
        "mcp_overrides",
    ] {
        if !counts[field].is_u64() {
            return Err(format!("invalid rule count {field}").into());
        }
    }

    for field in ["allow", "deny", "ask"] {
        let actual = sum_rule_table(&value["rules"][field], field)?;
        if counts[field].as_u64() != Some(actual) {
            return Err(format!("rule count mismatch for {field}").into());
        }
    }

    let dirs_len = value["additional_working_directories"]
        .as_object()
        .map(|o| o.len() as u64)
        .ok_or("invalid additional_working_directories")?;
    if counts["additional_working_directories"].as_u64() != Some(dirs_len) {
        return Err("rule count mismatch for additional_working_directories".into());
    }

    let overrides_len = value["mcp_overrides"]
        .as_object()
        .map(|o| o.len() as u64)
        .ok_or("invalid mcp_overrides")?;
    if counts["mcp_overrides"].as_u64() != Some(overrides_len) {
        return Err("rule count mismatch for mcp_overrides".into());
    }

    let pending_sandbox = value["pending_sandbox_request"].as_bool().unwrap_or(false);
    if pending_sandbox != !value["sandbox_request"].is_null() {
        return Err("inconsistent pending sandbox request state".into());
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

    fn sample(mode: &str, known: bool) -> Value {
        json!({
            "mode": mode,
            "mode_known": known,
            "mode_status": if known { "known" } else { "unknown" },
            "pre_plan_mode": null,
            "settings_default_mode": null,
            "bypass_available": false,
            "auto_mode_available": true,
            "auto_classifier_available": true,
            "remote_mode": false,
            "rule_counts": {
                "allow": 0,
                "deny": 0,
                "ask": 0,
                "additional_working_directories": 0,
                "mcp_overrides": 0,
            },
            "rules": {
                "allow": {},
                "deny": {},
                "ask": {},
            },
            "additional_working_directories": {},
            "mcp_overrides": {},
            "pending_approval_prompt": false,
            "pending_sandbox_request": false,
            "sandbox_request": null,
            "extra_context": {},
            "omitted_fields": [],
            "turn_active": false,
            "overlay_active": false,
        })
    }

    #[test]
    fn contract_requires_socket_and_allows_optional_instance() {
        let parser = INSPECT.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime inspect permission.mode",
                    "--socket",
                    "/tmp/c.sock"
                ])
                .is_ok()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime inspect permission.mode",
                    "--socket",
                    "/tmp/c.sock",
                    "--instance",
                    "inst-1",
                ])
                .is_ok()
        );
        assert!(
            parser
                .try_get_matches_from(["runtime inspect permission.mode"])
                .is_err()
        );
    }

    #[test]
    fn validates_known_unknown_rules_dirs_overrides_and_sandbox_request() {
        for mode in KNOWN_MODES {
            assert!(validate(sample(mode, true)).is_ok(), "{mode}");
        }
        let mut plan = sample("plan", true);
        plan["pre_plan_mode"] = json!("default");
        plan["rule_counts"]["allow"] = json!(2);
        plan["rules"]["allow"] = json!({"userSettings": ["Read", "Bash(git status:*)"]});
        plan["rule_counts"]["additional_working_directories"] = json!(1);
        plan["additional_working_directories"] = json!({"/tmp/extra": {"path": "/tmp/extra", "source": "cliArg"}});
        plan["rule_counts"]["mcp_overrides"] = json!(1);
        plan["mcp_overrides"] = json!({"srv": "default"});
        plan["pending_approval_prompt"] = json!(true);
        plan["pending_sandbox_request"] = json!(true);
        plan["sandbox_request"] = json!({"host": "example.invalid"});
        plan["extra_context"] = json!({"chromeHostToolAsksEnabled": true});
        assert!(validate(plan).is_ok());

        let unknown = sample("experimentalFutureMode", false);
        assert!(validate(unknown).is_ok());
    }

    #[test]
    fn rejects_error_ambiguous_or_inconsistent_payloads() {
        assert_eq!(
            validate(json!({"error": "ambiguous or missing interactive session state"}))
                .unwrap_err()
                .to_string(),
            "ambiguous or missing interactive session state"
        );
        assert!(validate(Value::Null).is_err());

        // Mismatched mode_known for a known mode
        let mut bad = sample("plan", true);
        bad["mode_known"] = json!(false);
        bad["mode_status"] = json!("unknown");
        assert!(validate(bad).is_err());

        // Mismatched mode_known for an unknown mode
        let mut bad = sample("futureMode", false);
        bad["mode_known"] = json!(true);
        bad["mode_status"] = json!("known");
        assert!(validate(bad).is_err());

        // Mismatched mode_status
        let mut bad = sample("plan", true);
        bad["mode_status"] = json!("unknown");
        assert!(validate(bad).is_err());

        // Empty or padded mode string
        let mut bad = sample("", false);
        assert!(validate(bad).is_err());
        bad = sample(" plan ", false);
        assert!(validate(bad).is_err());

        // Empty pre_plan_mode
        let mut bad = sample("plan", true);
        bad["pre_plan_mode"] = json!("");
        assert!(validate(bad).is_err());

        // Mismatched rule count vs rules array
        let mut bad = sample("default", true);
        bad["rule_counts"]["allow"] = json!(1);
        assert!(validate(bad).is_err());

        // Mismatched pending_sandbox_request vs sandbox_request
        let mut bad = sample("default", true);
        bad["pending_sandbox_request"] = json!(true);
        assert!(validate(bad).is_err());
    }
}
