use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::Arg;
use serde_json::{Value, json};

const ROUTES: &[Implementation] = &[Implementation {
    id: "inspector",
    interface: "Bun inspector over private Unix socket",
    custom: true,
    target: Target::Socket(include_str!("runtime.js")),
    tested: None,
}
.tested_on(
    "2.1.332",
    "tests/claude_runtime.py",
    "opt-in interactive TUI read-only model choices and effort inspection",
)];

pub const KNOWN_EFFORT_LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

const KNOWN_MODEL_SHAPE: Shape = Shape::Object(&[
    ("alias", Shape::String),
    ("model_id", Shape::String),
    ("family", Shape::String),
]);

pub const MODEL_CHOICES_SHAPE: Shape = Shape::Object(&[
    ("known_models", Shape::Array(&KNOWN_MODEL_SHAPE)),
    (
        "available_models",
        Shape::Nullable(&Shape::Array(&Shape::String)),
    ),
    ("restricted", Shape::Boolean),
    ("active_model", Shape::Nullable(&Shape::String)),
    ("active_model_source", Shape::String),
    (
        "fallback_chain",
        Shape::Nullable(&Shape::Array(&Shape::String)),
    ),
    ("org_default_model", Shape::Nullable(&Shape::String)),
    ("env_default_model", Shape::Nullable(&Shape::String)),
    ("turn_active", Shape::Boolean),
    ("overlay_active", Shape::Boolean),
]);

const BY_MODEL_EFFORT_SHAPE: Shape =
    Shape::Object(&[("model", Shape::String), ("level", Shape::String)]);

pub const EFFORT_SHAPE: Shape = Shape::Object(&[
    ("effective", Shape::Nullable(&Shape::String)),
    ("effective_known", Shape::Nullable(&Shape::Boolean)),
    ("source", Shape::String),
    ("session_effort_kind", Shape::String),
    ("session_effort_level", Shape::Nullable(&Shape::String)),
    ("env_effort_level", Shape::Nullable(&Shape::String)),
    ("settings_default_effort", Shape::Nullable(&Shape::String)),
    ("settings_legacy_effort", Shape::Nullable(&Shape::String)),
    ("settings_effort_level", Shape::Nullable(&Shape::String)),
    ("by_model", Shape::Array(&BY_MODEL_EFFORT_SHAPE)),
    ("active_model", Shape::Nullable(&Shape::String)),
    ("thinking_enabled", Shape::Boolean),
    ("fast_mode", Shape::Boolean),
    ("ultracode", Shape::Nullable(&Shape::Boolean)),
    ("turn_active", Shape::Boolean),
    ("overlay_active", Shape::Boolean),
]);

fn target() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("instance", "ID"),
    ]
}

pub const MODEL_CHOICES: Operation = Operation::new(
    "model.choices",
    "Read available interactive model choices, restrictions and selection metadata without mutating state (experimental)",
    "Claude TUI · session.host.modelStringsCache.modelStrings, store.getState().settings.availableModels and session.modelSelection",
    ROUTES,
)
.bind(Contract::read(
    "runtime inspect model.choices",
    target,
    MODEL_CHOICES_SHAPE,
));

pub const EFFORT: Operation = Operation::new(
    "effort",
    "Read the current interactive effort level, source and effort table without mutating state (experimental)",
    "Claude TUI · store.getState().sessionEffort, settingsEffortTable and session.modelSelection.mainLoopEffortState",
    ROUTES,
)
.bind(Contract::read("runtime inspect effort", target, EFFORT_SHAPE));

pub fn handles(op: &Operation) -> bool {
    op.name == MODEL_CHOICES.name || op.name == EFFORT.name
}

fn is_non_empty_trimmed(s: &str) -> bool {
    !s.is_empty() && s.trim() == s
}

pub fn is_known_effort_level(level: &str) -> bool {
    KNOWN_EFFORT_LEVELS.contains(&level)
}

fn validate_optional_string(value: &Value, field: &str) -> Result<()> {
    if let Some(s) = value.as_str()
        && !is_non_empty_trimmed(s)
    {
        return Err(format!("invalid {field} value").into());
    }
    Ok(())
}

fn validate_optional_string_array(value: &Value, field: &str) -> Result<()> {
    if let Some(items) = value.as_array() {
        for item in items {
            let s = item
                .as_str()
                .ok_or_else(|| format!("invalid {field} entry"))?;
            if !is_non_empty_trimmed(s) {
                return Err(format!("invalid {field} entry").into());
            }
        }
    }
    Ok(())
}

fn validate_model_choices(value: Value) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !MODEL_CHOICES_SHAPE.accepts(&value) {
        return Err("unexpected live model choices payload".into());
    }

    let known = value["known_models"]
        .as_array()
        .ok_or("missing known_models array")?;
    for entry in known {
        for field in ["alias", "model_id", "family"] {
            let s = entry[field]
                .as_str()
                .ok_or_else(|| format!("invalid known_models {field}"))?;
            if !is_non_empty_trimmed(s) {
                return Err(format!("invalid known_models {field}").into());
            }
        }
    }

    let restricted = value["restricted"].as_bool().unwrap_or(false);
    let has_available = !value["available_models"].is_null();
    if restricted != has_available {
        return Err("inconsistent model restriction state".into());
    }
    validate_optional_string_array(&value["available_models"], "available_models")?;
    validate_optional_string_array(&value["fallback_chain"], "fallback_chain")?;

    for field in ["active_model", "org_default_model", "env_default_model"] {
        validate_optional_string(&value[field], field)?;
    }

    let source = value["active_model_source"].as_str().unwrap_or("");
    let active_present = value["active_model"].is_string();
    match (source, active_present) {
        ("session_override" | "configured", true) | ("default", false) => {}
        _ => return Err("inconsistent active model source".into()),
    }

    Ok(value)
}

fn validate_effort(value: Value) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !EFFORT_SHAPE.accepts(&value) {
        return Err("unexpected live effort payload".into());
    }

    let kind = value["session_effort_kind"].as_str().unwrap_or("");
    if !is_non_empty_trimmed(kind) {
        return Err("invalid session_effort_kind value".into());
    }

    for field in [
        "effective",
        "session_effort_level",
        "env_effort_level",
        "settings_default_effort",
        "settings_legacy_effort",
        "settings_effort_level",
        "active_model",
    ] {
        validate_optional_string(&value[field], field)?;
    }

    if kind == "inherit" && !value["session_effort_level"].is_null() {
        return Err("inconsistent inherit session effort level".into());
    }
    if kind == "level" && !value["session_effort_level"].is_string() {
        return Err("missing session effort level".into());
    }

    let by_model = value["by_model"]
        .as_array()
        .ok_or("missing by_model array")?;
    for entry in by_model {
        for field in ["model", "level"] {
            let s = entry[field]
                .as_str()
                .ok_or_else(|| format!("invalid by_model {field}"))?;
            if !is_non_empty_trimmed(s) {
                return Err(format!("invalid by_model {field}").into());
            }
        }
    }

    let source = value["source"].as_str().unwrap_or("");
    let effective = value["effective"].as_str();
    let effective_known = value["effective_known"].as_bool();
    match (source, effective, effective_known) {
        ("default", None, None) => {}
        (
            "session" | "env" | "settings_by_model" | "settings_default" | "settings_legacy"
            | "settings",
            Some(level),
            Some(known),
        ) => {
            if known != is_known_effort_level(level) {
                return Err("inconsistent effort level classification".into());
            }
        }
        _ => return Err("inconsistent effort source or classification".into()),
    }

    Ok(value)
}

pub fn execute(conn: &mut Inspector, op: &Operation, script: &str) -> Result<Output> {
    let kind = if op.name == MODEL_CHOICES.name {
        "model_choices"
    } else if op.name == EFFORT.name {
        "effort"
    } else {
        return Err(format!("unsupported runtime operation {}", op.name).into());
    };
    let renderer = conn.renderer()?;
    let result = conn.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": renderer,
            "functionDeclaration": script,
            "arguments": [{"value": {"kind": kind}}],
            "returnByValue": true
        }),
    )?;
    let value = result["result"]["value"].clone();
    if op.name == MODEL_CHOICES.name {
        validate_model_choices(value).map(Output::Json)
    } else {
        validate_effort(value).map(Output::Json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_choices() -> Value {
        json!({
            "known_models": [
                {"alias": "haiku45", "model_id": "claude-haiku-4-5-20251001", "family": "haiku"},
                {"alias": "sonnet46", "model_id": "claude-sonnet-4-6", "family": "sonnet"},
            ],
            "available_models": null,
            "restricted": false,
            "active_model": null,
            "active_model_source": "default",
            "fallback_chain": null,
            "org_default_model": null,
            "env_default_model": null,
            "turn_active": false,
            "overlay_active": false,
        })
    }

    fn sample_effort() -> Value {
        json!({
            "effective": null,
            "effective_known": null,
            "source": "default",
            "session_effort_kind": "inherit",
            "session_effort_level": null,
            "env_effort_level": null,
            "settings_default_effort": null,
            "settings_legacy_effort": null,
            "settings_effort_level": null,
            "by_model": [],
            "active_model": null,
            "thinking_enabled": true,
            "fast_mode": false,
            "ultracode": false,
            "turn_active": false,
            "overlay_active": false,
        })
    }

    #[test]
    fn contracts_require_socket_and_allow_optional_instance() {
        for (op, cmd) in [
            (&MODEL_CHOICES, "runtime inspect model.choices"),
            (&EFFORT, "runtime inspect effort"),
        ] {
            let parser = op.contract.unwrap().parser();
            assert!(
                parser
                    .clone()
                    .try_get_matches_from([cmd, "--socket", "/tmp/r.sock"])
                    .is_ok()
            );
            assert!(
                parser
                    .clone()
                    .try_get_matches_from([cmd, "--socket", "/tmp/r.sock", "--instance", "inst-1"])
                    .is_ok()
            );
            assert!(parser.try_get_matches_from([cmd]).is_err());
        }
    }

    #[test]
    fn validates_model_choices_and_rejects_inconsistencies() {
        assert!(validate_model_choices(sample_choices()).is_ok());

        let mut restricted = sample_choices();
        restricted["available_models"] = json!(["sonnet", "haiku"]);
        restricted["restricted"] = json!(true);
        restricted["active_model"] = json!("sonnet");
        restricted["active_model_source"] = json!("configured");
        assert!(validate_model_choices(restricted).is_ok());

        // Error object fails closed
        assert_eq!(
            validate_model_choices(json!({"error": "missing runtime model strings cache"}))
                .unwrap_err()
                .to_string(),
            "missing runtime model strings cache"
        );

        // Inconsistent restricted flag
        let mut bad = sample_choices();
        bad["restricted"] = json!(true);
        assert!(validate_model_choices(bad).is_err());

        // Inconsistent active_model_source
        let mut bad = sample_choices();
        bad["active_model_source"] = json!("configured");
        assert!(validate_model_choices(bad).is_err());

        // Empty model_id in known_models
        let mut bad = sample_choices();
        bad["known_models"][0]["model_id"] = json!("");
        assert!(validate_model_choices(bad).is_err());
    }

    #[test]
    fn validates_effort_levels_and_rejects_inconsistencies() {
        assert!(validate_effort(sample_effort()).is_ok());

        for level in KNOWN_EFFORT_LEVELS {
            let mut eff = sample_effort();
            eff["effective"] = json!(level);
            eff["effective_known"] = json!(true);
            eff["source"] = json!("session");
            eff["session_effort_kind"] = json!("level");
            eff["session_effort_level"] = json!(level);
            assert!(validate_effort(eff).is_ok(), "{level}");
        }

        // Unknown future effort level is accepted when explicitly marked effective_known: false
        let mut future = sample_effort();
        future["effective"] = json!("ultra");
        future["effective_known"] = json!(false);
        future["source"] = json!("env");
        future["env_effort_level"] = json!("ultra");
        assert!(validate_effort(future).is_ok());

        // Error object fails closed
        assert_eq!(
            validate_effort(json!({"error": "inconsistent session effort state"}))
                .unwrap_err()
                .to_string(),
            "inconsistent session effort state"
        );

        // Mismatched effective_known
        let mut bad = sample_effort();
        bad["effective"] = json!("high");
        bad["effective_known"] = json!(false);
        bad["source"] = json!("env");
        assert!(validate_effort(bad).is_err());

        // Default source with non-null effective
        let mut bad = sample_effort();
        bad["effective"] = json!("high");
        bad["effective_known"] = json!(true);
        assert!(validate_effort(bad).is_err());

        // Inherit kind with non-null session_effort_level
        let mut bad = sample_effort();
        bad["session_effort_level"] = json!("high");
        assert!(validate_effort(bad).is_err());
    }
}
