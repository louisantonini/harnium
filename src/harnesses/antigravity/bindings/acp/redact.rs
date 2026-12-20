use serde_json::{Map, Value, json};

pub(super) const PROTECTED_TOOL_FIELDS: &[&str] = &[
    "args",
    "content",
    "locations",
    "rawInput",
    "rawOutput",
    "title",
];

fn normalize_key(key: &str) -> String {
    key.chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

fn is_sensitive_key(key: &str) -> bool {
    matches!(
        normalize_key(key).as_str(),
        "thinking"
            | "thoughtsignature"
            | "thinkingsignature"
            | "redactedthinking"
            | "encryptedcontent"
            | "reasoning"
            | "reasoningcontent"
            | "systemprompt"
            | "systeminstruction"
            | "apikey"
            | "apisecret"
            | "accesstoken"
            | "refreshtoken"
            | "idtoken"
            | "bearertoken"
            | "authtoken"
            | "secret"
            | "clientsecret"
            | "password"
            | "passwd"
            | "privatekey"
            | "authorization"
            | "credentials"
    )
}

fn is_always_tool_secret(key: &str) -> bool {
    matches!(
        normalize_key(key).as_str(),
        "rawinput" | "rawoutput" | "toolsecret"
    )
}

fn is_hidden_reasoning_block(map: &Map<String, Value>) -> bool {
    map.get("thought") == Some(&Value::Bool(true))
        || matches!(
            map.get("type").and_then(Value::as_str),
            Some("thinking" | "redacted_thinking")
        )
}

fn join_path(prefix: &str, segment: &str) -> String {
    if prefix.is_empty() {
        segment.to_owned()
    } else {
        format!("{prefix}.{segment}")
    }
}

pub(super) fn sanitize_value_with_paths(
    value: &Value,
    prefix: &str,
    redacted_fields: &mut Vec<String>,
    include_tool_fields: bool,
) -> Value {
    match value {
        Value::Object(map) => {
            if is_hidden_reasoning_block(map) {
                let mut had_sensitive_child = false;
                for key in map.keys() {
                    if !matches!(key.as_str(), "type" | "thought") {
                        redacted_fields.push(join_path(prefix, key));
                        had_sensitive_child = true;
                    }
                }
                if !had_sensitive_child {
                    redacted_fields.push(if prefix.is_empty() {
                        "thought".to_owned()
                    } else {
                        prefix.to_owned()
                    });
                }
                let mut redacted = Map::new();
                if let Some(block_type) = map.get("type").and_then(Value::as_str) {
                    redacted.insert("type".into(), json!(block_type));
                }
                if map.get("thought") == Some(&Value::Bool(true)) {
                    redacted.insert("thought".into(), json!(true));
                }
                redacted.insert("redacted".into(), json!(true));
                return Value::Object(redacted);
            }

            let mut out = Map::new();
            for (key, val) in map {
                let path = join_path(prefix, key);
                if is_sensitive_key(key)
                    || is_always_tool_secret(key)
                    || (include_tool_fields && PROTECTED_TOOL_FIELDS.contains(&key.as_str()))
                {
                    redacted_fields.push(path);
                } else {
                    out.insert(
                        key.clone(),
                        sanitize_value_with_paths(val, &path, redacted_fields, include_tool_fields),
                    );
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(idx, item)| {
                    let path = format!("{prefix}[{idx}]");
                    sanitize_value_with_paths(item, &path, redacted_fields, include_tool_fields)
                })
                .collect(),
        ),
        _ => value.clone(),
    }
}

pub(super) fn normalize_redacted_fields(fields: &mut Vec<String>) {
    fields.sort();
    fields.dedup();
}

pub(in super::super) fn redact_tool_fields(raw: &Value) -> (Map<String, Value>, Vec<String>) {
    let mut map = raw.as_object().cloned().unwrap_or_default();
    let mut redacted_fields = Vec::new();
    for &field in PROTECTED_TOOL_FIELDS {
        if map.remove(field).is_some() {
            redacted_fields.push(field.to_owned());
        }
    }
    let mut sanitized = Map::new();
    for (key, val) in &map {
        if is_sensitive_key(key) || is_always_tool_secret(key) {
            redacted_fields.push(key.clone());
        } else {
            sanitized.insert(
                key.clone(),
                sanitize_value_with_paths(val, key, &mut redacted_fields, false),
            );
        }
    }
    normalize_redacted_fields(&mut redacted_fields);
    (sanitized, redacted_fields)
}

pub(in super::super) fn sanitize_update(raw: &Value, kind: &str) -> (Value, Vec<String>) {
    let is_tool_like = kind.starts_with("tool_call") || raw.get("toolCallId").is_some();
    let mut redacted_fields = Vec::new();
    let sanitized = sanitize_value_with_paths(raw, "", &mut redacted_fields, is_tool_like);
    normalize_redacted_fields(&mut redacted_fields);
    (sanitized, redacted_fields)
}

pub(super) fn sanitize_meta(
    meta: Option<&Map<String, Value>>,
    redacted_fields: &mut Vec<String>,
) -> Option<Value> {
    meta.map(|m| sanitize_value_with_paths(&Value::Object(m.clone()), "meta", redacted_fields, false))
}

pub(in super::super) fn sanitize_json(value: &Value) -> (Value, Vec<String>) {
    let mut redacted_fields = Vec::new();
    let sanitized = sanitize_value_with_paths(value, "", &mut redacted_fields, false);
    normalize_redacted_fields(&mut redacted_fields);
    (sanitized, redacted_fields)
}
