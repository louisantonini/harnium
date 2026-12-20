use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::Arg;
use serde_json::{Value, json};

const ROUTES: &Implementation = &Implementation {
    id: "inspector",
    interface: "Bun inspector over private Unix socket",
    custom: true,
    target: Target::Socket(include_str!("permission_mode.js")),
    tested: None,
}
.tested_on(
    "2.1.332",
    "tests/claude_permission_mode.py",
    "opt-in interactive TUI read-only permission mode and state inspection",
);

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
    ("pending_approval_prompt", Shape::Boolean),
    ("pending_sandbox_request", Shape::Boolean),
    ("turn_active", Shape::Boolean),
    ("overlay_active", Shape::Boolean),
]);

fn target() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("instance", "ID"),
    ]
}

pub const INSPECT: Operation = Operation::new(
    "permission.mode",
    "Read interactive TUI permission mode and permission context state without changing permissions (experimental)",
    "Claude TUI · store.getState().toolPermissionContext and turn.getSnapshot",
    ROUTES,
)
.bind(Contract::read("runtime inspect permission.mode", target, SHAPE));

pub fn handles(op: &Operation) -> bool {
    op.name == INSPECT.name
}

fn is_non_empty_trimmed(s: &str) -> bool {
    !s.is_empty() && s.trim() == s
}

pub fn is_known_mode(mode: &str) -> bool {
    KNOWN_MODES.contains(&mode)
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
            "pending_approval_prompt": false,
            "pending_sandbox_request": false,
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
    fn validates_known_and_unknown_permission_modes() {
        for mode in KNOWN_MODES {
            assert!(validate(sample(mode, true)).is_ok(), "{mode}");
        }
        let mut plan = sample("plan", true);
        plan["pre_plan_mode"] = json!("default");
        plan["rule_counts"]["allow"] = json!(2);
        plan["pending_approval_prompt"] = json!(true);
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

        // Negative rule count
        let mut bad = sample("default", true);
        bad["rule_counts"]["allow"] = json!(-1);
        assert!(validate(bad).is_err());
    }
}
