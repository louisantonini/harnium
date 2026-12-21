use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const IMPLEMENTATION: &Implementation = &Implementation {
    id: "inspector",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: true,
    target: Target::Socket(include_str!("model.js")),
};

const INSPECT_SHAPE: Shape = Shape::Object(&[
    ("effective", Shape::Nullable(&Shape::String)),
    ("configured", Shape::Nullable(&Shape::String)),
    ("session_override", Shape::Nullable(&Shape::String)),
    ("source", Shape::String),
    ("settings_model", Shape::Nullable(&Shape::String)),
    ("initial_layer", Shape::Nullable(&Shape::String)),
    ("fast_mode", Shape::Boolean),
    ("thinking_enabled", Shape::Boolean),
    ("turn_active", Shape::Boolean),
]);

const SET_SHAPE: Shape = Shape::Object(&[
    ("effective", Shape::Nullable(&Shape::String)),
    ("configured", Shape::Nullable(&Shape::String)),
    ("session_override", Shape::Nullable(&Shape::String)),
    ("previous_effective", Shape::Nullable(&Shape::String)),
    ("source", Shape::String),
    ("persisted", Shape::Boolean),
    ("turn_active", Shape::Boolean),
]);

fn target() -> Vec<Arg> {
    crate::harnesses::claude::bindings::inspector_target()
}

pub const INSPECT: Binding = Binding::new(
    "model",
    "Inspect the active interactive model, override state and source (experimental)",
    "Claude TUI · store.getState().mainLoopModel, mainLoopModelForSession and session.modelSelection",
    IMPLEMENTATION,
)
.bind(Contract::read("runtime inspect model", target, INSPECT_SHAPE));

pub const SET: Binding = Binding::new(
    "model.set",
    "Set or clear the in-session interactive model override without persisting settings (experimental)",
    "Claude TUI · store.setState(mainLoopModelForSession)",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime model set",
    args: || {
        let mut args = target();
        args.extend([
            option("model", "MODEL")
                .conflicts_with("clear")
                .required_unless_arg("clear")
                .help("Target model alias or name to set as in-session override (cannot combine with --clear)"),
            flag("clear")
                .conflicts_with("model")
                .required_unless_arg("model")
                .help("Clear the in-session model override back to configured default (cannot combine with --model)"),
            option("expect", "CURRENT")
                .conflicts_with("expect-default")
                .required_unless_arg("expect-default")
                .help("Expected current active model name before applying change (cannot combine with --expect-default)"),
            flag("expect-default")
                .conflicts_with("expect")
                .required_unless_arg("expect")
                .help("Expect no active model override currently set (cannot combine with --expect)"),
        ]);
        args
    },
    effect: Effect::Edit,
    response: Response::Json(SET_SHAPE),
});

pub fn handles(op: &Binding) -> bool {
    op.name == INSPECT.name || op.name == SET.name
}

pub fn validate_model_name(raw: &str) -> Result<()> {
    if raw.is_empty() || raw.len() > 128 || raw.trim() != raw || raw.starts_with('-') {
        return Err("invalid model name".into());
    }
    if !raw.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(b, b'.' | b'_' | b':' | b'/' | b'@' | b'[' | b']' | b'-')
    }) {
        return Err("invalid model name".into());
    }
    Ok(())
}

fn checked(value: Value) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !value.is_object() {
        return Err("unknown live model outcome".into());
    }
    Ok(value)
}

fn invoke(conn: &mut Inspector, script: &str, input: Value) -> Result<Value> {
    let renderer = conn.renderer()?;
    let result = conn.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": renderer,
            "functionDeclaration": script,
            "arguments": [{"value": input}],
            "returnByValue": true
        }),
    )?;
    checked(result["result"]["value"].clone())
}

pub fn execute(
    conn: &mut Inspector,
    op: &Binding,
    script: &str,
    options: &ArgMatches,
) -> Result<Output> {
    if op.name == INSPECT.name {
        return invoke(conn, script, json!({"kind": "inspect"})).map(Output::Json);
    }
    if op.name != SET.name {
        return Err(format!("unsupported model operation {}", op.name).into());
    }

    let target_model = if options.get_flag("clear") {
        None
    } else {
        let model = options.get_one::<String>("model").ok_or("missing model")?;
        validate_model_name(model)?;
        Some(model.as_str())
    };

    let expected = if options.get_flag("expect-default") {
        None
    } else {
        let current = options
            .get_one::<String>("expect")
            .ok_or("missing expected model")?;
        validate_model_name(current)?;
        Some(current.as_str())
    };

    let reply = invoke(
        conn,
        script,
        json!({
            "kind": "set",
            "model": target_model,
            "expected": expected,
        }),
    )?;
    if reply["updated"] != true {
        return Err("model change unconfirmed, inspect before retrying".into());
    }

    let previous_effective = reply["previous_effective"].clone();
    let expected_override = reply["expected_override"].clone();
    let expected_effective = reply["expected_effective"].clone();

    let until = Instant::now() + Duration::from_secs(1);
    loop {
        let snapshot = invoke(conn, script, json!({"kind": "inspect"}))?;
        if snapshot["session_override"] == expected_override
            && snapshot["effective"] == expected_effective
        {
            return Ok(Output::Json(json!({
                "effective": snapshot["effective"],
                "configured": snapshot["configured"],
                "session_override": snapshot["session_override"],
                "previous_effective": previous_effective,
                "source": snapshot["source"],
                "persisted": false,
                "turn_active": snapshot["turn_active"],
            })));
        }
        if Instant::now() >= until {
            return Err("model change unconfirmed, inspect before retrying".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_model_names_and_rejects_malformed_inputs() {
        for ok in [
            "haiku",
            "sonnet",
            "opus",
            "claude-haiku-4-5-20251001",
            "claude-sonnet-5-5",
            "claude-opus-4-6[1m]",
            "anthropic/claude-sonnet-4-6",
        ] {
            assert!(validate_model_name(ok).is_ok(), "{ok:?}");
        }
        let long = "a".repeat(129);
        for bad in [
            "", " ", " haiku", "haiku ", "haiku\n", "-haiku", "haiku 2", &long,
        ] {
            assert!(validate_model_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn contracts_enforce_guards_and_mutual_exclusion() {
        let inspect = INSPECT.contract.unwrap().parser();
        assert!(
            inspect
                .clone()
                .try_get_matches_from(["runtime inspect model", "--socket", "/tmp/m.sock"])
                .is_ok()
        );
        assert!(
            inspect
                .try_get_matches_from(["runtime inspect model"])
                .is_err()
        );

        let set = SET.contract.unwrap().parser();
        assert!(
            set.clone()
                .try_get_matches_from([
                    "runtime model set",
                    "--socket",
                    "/tmp/m.sock",
                    "--expect-default",
                    "--model",
                    "haiku",
                ])
                .is_ok()
        );
        assert!(
            set.clone()
                .try_get_matches_from([
                    "runtime model set",
                    "--socket",
                    "/tmp/m.sock",
                    "--expect",
                    "haiku",
                    "--clear",
                ])
                .is_ok()
        );
        // Missing guard
        assert!(
            set.clone()
                .try_get_matches_from([
                    "runtime model set",
                    "--socket",
                    "/tmp/m.sock",
                    "--model",
                    "haiku"
                ])
                .is_err()
        );
        // Conflicting guards
        assert!(
            set.clone()
                .try_get_matches_from([
                    "runtime model set",
                    "--socket",
                    "/tmp/m.sock",
                    "--expect",
                    "haiku",
                    "--expect-default",
                    "--model",
                    "sonnet",
                ])
                .is_err()
        );
        // Missing target model / clear
        assert!(
            set.clone()
                .try_get_matches_from([
                    "runtime model set",
                    "--socket",
                    "/tmp/m.sock",
                    "--expect-default"
                ])
                .is_err()
        );
        // Conflicting --model and --clear
        assert!(
            set.try_get_matches_from([
                "runtime model set",
                "--socket",
                "/tmp/m.sock",
                "--expect",
                "haiku",
                "--model",
                "sonnet",
                "--clear",
            ])
            .is_err()
        );
    }

    #[test]
    fn shapes_accept_expected_payloads_and_reject_invalid() {
        assert!(INSPECT_SHAPE.accepts(&json!({
            "effective": null,
            "configured": null,
            "session_override": null,
            "source": "default",
            "settings_model": null,
            "initial_layer": null,
            "fast_mode": false,
            "thinking_enabled": true,
            "turn_active": false,
        })));
        assert!(INSPECT_SHAPE.accepts(&json!({
            "effective": "haiku",
            "configured": "sonnet",
            "session_override": "haiku",
            "source": "session_override",
            "settings_model": "sonnet",
            "initial_layer": "project_settings",
            "fast_mode": false,
            "thinking_enabled": true,
            "turn_active": false,
        })));
        assert!(!INSPECT_SHAPE.accepts(&json!({"effective": "haiku"})));

        assert!(SET_SHAPE.accepts(&json!({
            "effective": "haiku",
            "configured": null,
            "session_override": "haiku",
            "previous_effective": null,
            "source": "session_override",
            "persisted": false,
            "turn_active": false,
        })));
        assert!(!SET_SHAPE.accepts(&json!({
            "effective": "haiku",
            "persisted": "no",
        })));
    }

    #[test]
    fn checked_rejects_errors_and_non_objects() {
        assert_eq!(
            checked(json!({"error": "current model changed"}))
                .unwrap_err()
                .to_string(),
            "current model changed"
        );
        assert!(checked(Value::Null).is_err());
        assert!(checked(json!({"updated": true})).is_ok());
    }
}
