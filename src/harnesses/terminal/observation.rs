use crate::harnesses::permissions::CallbackPermissions;
use serde_json::{Value, json};

// Keep native names and precision. Only forward known metadata, never arbitrary
// callback input (which can include private text, credentials or user information).
fn metadata(data: &Value) -> Value {
    let mut out = json!({});
    for key in [
        "session_id",
        "conversation_id",
        "conversationId",
        "cwd",
        "version",
    ] {
        if let Some(text) = data[key].as_str() {
            out[key] = json!(text);
        }
    }
    for (group, fields) in [
        ("model", &["id", "display_name"][..]),
        ("workspace", &["current_dir", "project_dir"][..]),
        (
            "context_window",
            &[
                "used_percentage",
                "remaining_percentage",
                "context_window_size",
                "total_input_tokens",
                "total_output_tokens",
            ][..],
        ),
        (
            "cost",
            &[
                "total_cost_usd",
                "total_duration_ms",
                "total_api_duration_ms",
                "total_lines_added",
                "total_lines_removed",
            ][..],
        ),
    ] {
        for &field in fields {
            let v = &data[group][field];
            if v.is_number() || (matches!(group, "model" | "workspace") && v.is_string()) {
                out[group][field] = v.clone();
            }
        }
    }
    out
}

/// Extract allowlisted metadata for a terminal launch hook. Claude's
/// UserPromptSubmit and status line have distinct payloads.
pub fn observation(kind: &str, data: &Value) -> Value {
    if !data.is_object() {
        return json!({});
    }
    match kind {
        "codex" => json!({"session_id":data["session_id"].as_str()}),
        "claude" => metadata(data),
        "claude-mode" => {
            let mode = match CallbackPermissions::decode("claude", data) {
                Some(CallbackPermissions::Claude { mode }) => mode,
                _ => None,
            };
            json!({"session_id":data["session_id"].as_str(),"permission_mode":mode})
        }
        "antigravity" => {
            let mut out = metadata(data);
            let (mode, sandbox) = match CallbackPermissions::decode(kind, data) {
                Some(CallbackPermissions::Antigravity { mode, sandbox }) => (mode, sandbox),
                _ => (None, None),
            };
            out["cycle_mode"] = json!(mode);
            out["sandbox"]["enabled"] = json!(sandbox);
            out
        }
        _ => json!({}),
    }
}

#[test]
fn permission_reports_only_forward_native_metadata() {
    let v = json!({"session_id":"x", "prompt":"secret", "permission_mode":"plan",
        "cycle_mode":"auto","sandbox":{"enabled":false,"paths":["secret"]}});
    assert_eq!(
        observation("claude-mode", &v),
        json!({"session_id":"x","permission_mode":"plan"})
    );
    assert_eq!(
        observation("antigravity", &v),
        json!({"session_id":"x","cycle_mode":"auto","sandbox":{"enabled":false}})
    );
    assert_eq!(
        observation("antigravity", &json!({}))["cycle_mode"],
        Value::Null
    );
}
