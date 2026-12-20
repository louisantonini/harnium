use super::super::acp::acp_child::{
    ChildTarget, find_parents_of, resolve_authoritative_profile, resolve_brain_profile,
    verify_child_ancestry, verify_project_and_neutral,
};
use super::super::acp::verify_root_session_in_project;
use super::{
    LIMIT, directory, id, local, parse_u64_arg, reader, validate_opt_str,
};
use crate::core::{Binding, Output, Result, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, ErrorKind, Read};
use std::path::{Path, PathBuf};

const MAX_TRANSCRIPT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TRANSCRIPT_LINES: usize = 65_536;
const MAX_MESSAGE_FILES: usize = 4096;
const MAX_MESSAGE_BYTES: u64 = 4 * 1024 * 1024;
const DEFAULT_PAGE_LIMIT: usize = 256;
const MAX_PAGE_LIMIT: usize = 1024;

const SYS_PREFIX: &str = "The following is a <SYSTEM_MESSAGE> not actually sent by the user. It is provided by the system as important information to pay attention to.";

const TOOL_CALL: Shape = Shape::Object(&[
    ("id", Shape::Nullable(&Shape::String)),
    ("name", Shape::String),
    ("args", Shape::Any),
    ("extra_fields", Shape::Any),
]);

const TRANSCRIPT_STEP: Shape = Shape::Object(&[
    ("step", Shape::Integer),
    ("type", Shape::String),
    ("status", Shape::String),
    ("source", Shape::String),
    ("created_at", Shape::String),
    ("model", Shape::Nullable(&Shape::String)),
    ("input_tokens", Shape::Nullable(&Shape::Integer)),
    ("output_tokens", Shape::Nullable(&Shape::Integer)),
    ("cache_read_tokens", Shape::Nullable(&Shape::Integer)),
    ("sender", Shape::Nullable(&Shape::String)),
    ("priority", Shape::Nullable(&Shape::String)),
    ("message_timestamp", Shape::Nullable(&Shape::String)),
    ("verified_coordinator", Shape::Nullable(&Shape::Boolean)),
    ("content", Shape::Nullable(&Shape::String)),
    ("tool_calls", Shape::Array(&TOOL_CALL)),
    ("error", Shape::Nullable(&Shape::String)),
    ("has_thinking", Shape::Boolean),
    ("truncated_fields", Shape::Array(&Shape::String)),
    ("excluded_fields", Shape::Array(&Shape::String)),
    ("extra_fields", Shape::Any),
]);

const LIFECYCLE: Shape = Shape::Object(&[
    ("state", Shape::String),
    ("last_step", Shape::Nullable(&Shape::Integer)),
    ("last_step_type", Shape::Nullable(&Shape::String)),
    ("last_step_status", Shape::Nullable(&Shape::String)),
    ("pending_tool_calls", Shape::Boolean),
    ("latest_model", Shape::Nullable(&Shape::String)),
]);

const MAILBOX_MESSAGE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("sender", Shape::String),
    ("recipient", Shape::String),
    ("priority", Shape::String),
    ("timestamp", Shape::String),
    ("title", Shape::Nullable(&Shape::String)),
    ("content", Shape::Nullable(&Shape::String)),
    ("verified_coordinator", Shape::Boolean),
    ("content_excluded", Shape::Boolean),
    ("read", Shape::Nullable(&Shape::Boolean)),
    ("content_kind", Shape::Nullable(&Shape::String)),
    ("source_conversation_id", Shape::Nullable(&Shape::String)),
    ("root_conversation_id", Shape::Nullable(&Shape::String)),
    ("source_step_index", Shape::Nullable(&Shape::Integer)),
    ("source_tool_call_id", Shape::Nullable(&Shape::String)),
    ("source_tool_name", Shape::Nullable(&Shape::String)),
    ("excluded_fields", Shape::Array(&Shape::String)),
    ("extra_fields", Shape::Any),
]);

fn scoped_child_args() -> Vec<Arg> {
    vec![
        option("project", "DIR")
            .required(true)
            .help("Canonical project directory scoped to the child's ancestry"),
        option("parent", "ID")
            .required(true)
            .help("Direct parent conversation UUID"),
        option("child", "ID")
            .required(true)
            .help("Child conversation UUID"),
        option("brain", "DIR")
            .help("Explicit AGY brain directory (defaults to $HOME/.gemini/antigravity-cli/brain)"),
        option("offset", "COUNT").help("0-based record offset for pagination (default 0)"),
        option("limit", "COUNT").help("Maximum records per page, 1 to 1024 (default 256)"),
    ]
}

fn scoped_root_args() -> Vec<Arg> {
    vec![
        option("project", "DIR")
            .required(true)
            .help("Canonical project directory verified via local ACP session/list membership"),
        option("session", "ID")
            .required(true)
            .help("Root conversation UUID"),
        option("offset", "COUNT").help("0-based record offset for pagination (default 0)"),
        option("limit", "COUNT").help("Maximum records per page, 1 to 1024 (default 256)"),
    ]
}

pub(in super::super) const ROOT_TRANSCRIPT: Binding = Binding::new(
    "session.transcript",
    "Read scoped full transcript steps for a verified root conversation, including running snapshots, ordered planner outputs, tool calls/results and lifecycle",
    "AGY 1.5.31 · <root>/.system_generated/logs/transcript_full.jsonl",
    &local(root_transcript),
)
.bind(Contract::read(
    "conversation transcript",
    scoped_root_args,
    Shape::Object(&[
        ("project", Shape::String),
        ("session", Shape::String),
        ("lifecycle", LIFECYCLE),
        ("offset", Shape::Integer),
        ("limit", Shape::Integer),
        ("total_steps", Shape::Nullable(&Shape::Integer)),
        ("scanned_steps", Shape::Integer),
        ("has_more", Shape::Boolean),
        ("next_offset", Shape::Nullable(&Shape::Integer)),
        ("truncated", Shape::Boolean),
        ("truncation_reason", Shape::Nullable(&Shape::String)),
        ("steps", Shape::Array(&TRANSCRIPT_STEP)),
    ]),
));

pub(super) const TRANSCRIPT: Binding = Binding::new(
    "subagents.transcript",
    "Read scoped full transcript steps for a verified child conversation, including running snapshots, ordered planner outputs, tool calls/results, lifecycle and verifiable coordinator messages",
    "AGY 1.5.31 · <child>/.system_generated/logs/transcript_full.jsonl",
    &local(transcript),
)
.bind(Contract::read(
    "conversation subagent transcript",
    scoped_child_args,
    Shape::Object(&[
        ("project", Shape::String),
        ("root", Shape::String),
        ("parent", Shape::String),
        ("child", Shape::String),
        ("ancestors", Shape::Array(&Shape::String)),
        ("registry_state", Shape::String),
        ("spawn_step", Shape::Nullable(&Shape::Integer)),
        ("type_name", Shape::Nullable(&Shape::String)),
        ("role", Shape::Nullable(&Shape::String)),
        ("lifecycle", LIFECYCLE),
        ("offset", Shape::Integer),
        ("limit", Shape::Integer),
        ("total_steps", Shape::Nullable(&Shape::Integer)),
        ("scanned_steps", Shape::Integer),
        ("has_more", Shape::Boolean),
        ("next_offset", Shape::Nullable(&Shape::Integer)),
        ("truncated", Shape::Boolean),
        ("truncation_reason", Shape::Nullable(&Shape::String)),
        ("steps", Shape::Array(&TRANSCRIPT_STEP)),
    ]),
));

pub(super) const MESSAGES: Binding = Binding::new(
    "subagents.messages",
    "Read scoped persisted inter-agent mailbox messages and read receipts for a verified child conversation",
    "AGY 1.5.31 · <child>/.system_generated/messages/<message>.json · read.json",
    &local(messages),
)
.bind(Contract::read(
    "conversation subagent messages",
    scoped_child_args,
    Shape::Object(&[
        ("project", Shape::String),
        ("root", Shape::String),
        ("parent", Shape::String),
        ("child", Shape::String),
        ("ancestors", Shape::Array(&Shape::String)),
        ("read_state_present", Shape::Boolean),
        ("offset", Shape::Integer),
        ("limit", Shape::Integer),
        ("total_messages", Shape::Nullable(&Shape::Integer)),
        ("scanned_messages", Shape::Integer),
        ("has_more", Shape::Boolean),
        ("next_offset", Shape::Nullable(&Shape::Integer)),
        ("truncated", Shape::Boolean),
        ("truncation_reason", Shape::Nullable(&Shape::String)),
        ("messages", Shape::Array(&MAILBOX_MESSAGE)),
    ]),
));

pub(super) fn extract_descriptor_meta(
    v: &Value,
) -> Result<(Option<&str>, Option<&str>, Option<Vec<&str>>)> {
    let (type_name, role) = match v.get("subagentDescriptor") {
        None | Some(Value::Null) => (None, None),
        Some(Value::Object(map)) => (
            validate_opt_str(map.get("typeName"), "subagentDescriptor.typeName")?,
            validate_opt_str(map.get("role"), "subagentDescriptor.role")?,
        ),
        Some(_) => return Err("invalid AGY subagentDescriptor".into()),
    };
    let workspace_uris = match v.get("workspaceUris") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => Some(
            items
                .iter()
                .map(|item| item.as_str().ok_or("invalid AGY workspaceUris entry"))
                .collect::<std::result::Result<Vec<_>, _>>()?,
        ),
        Some(_) => return Err("invalid AGY workspaceUris".into()),
    };
    Ok((type_name, role, workspace_uris))
}

struct ScopedTarget<'a> {
    project: String,
    brain: PathBuf,
    parent: &'a str,
    child: &'a str,
    root: String,
    ancestors: Vec<String>,
    descriptor: Value,
    offset: usize,
    limit: usize,
}

fn parse_page_args(m: &ArgMatches) -> Result<(usize, usize)> {
    let offset_u64 = parse_u64_arg(m, "offset", 0)?;
    let offset = usize::try_from(offset_u64).map_err(|_| "--offset out of range")?;
    let limit_u64 = parse_u64_arg(m, "limit", DEFAULT_PAGE_LIMIT as u64)?;
    if !(1..=MAX_PAGE_LIMIT as u64).contains(&limit_u64) {
        return Err("--limit must be 1 to 1024".into());
    }
    Ok((offset, limit_u64 as usize))
}

fn verify_scoped_target(m: &ArgMatches) -> Result<ScopedTarget<'_>> {
    let child = id(m, "child")?;
    let parent = id(m, "parent")?;
    if child == parent {
        return Err("child session ID cannot equal parent session ID".into());
    }
    let brain = resolve_brain_profile(m.get_one::<String>("brain").map(String::as_str))?;
    let raw_project = m
        .get_one::<String>("project")
        .ok_or("missing --project directory")?;
    let (project, ws, neutral) = verify_project_and_neutral(raw_project)?;
    let (offset, limit) = parse_page_args(m)?;

    let target = ChildTarget {
        parent,
        home: PathBuf::new(),
        brain: brain.clone(),
    };
    let verified = verify_child_ancestry(&ws, child, &target, &neutral)?;
    Ok(ScopedTarget {
        project,
        brain,
        parent,
        child,
        root: verified.root,
        ancestors: verified.ancestors,
        descriptor: verified.descriptor,
        offset,
        limit,
    })
}

fn optional_u64(v: &Value, key: &str) -> Result<Option<u64>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => val
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("invalid AGY integer field `{key}`").into()),
    }
}

fn optional_error_string(v: &Value) -> Result<Option<String>> {
    match v.get("error") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(other) => Ok(Some(other.to_string())),
    }
}

fn string_array(v: &Value, key: &str) -> Result<Vec<String>> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("invalid AGY string array element in `{key}`").into())
            })
            .collect(),
        Some(_) => Err(format!("invalid AGY array field `{key}`").into()),
    }
}

fn push_unique(list: &mut Vec<String>, item: impl Into<String>) {
    let s = item.into();
    if !list.iter().any(|existing| existing == &s) {
        list.push(s);
    }
}

fn normalize_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn is_sensitive_key(key: &str, val: &Value) -> bool {
    let norm = normalize_key(key);
    if matches!(
        norm.as_str(),
        "thinking"
            | "thought"
            | "thoughtsignature"
            | "reasoning"
            | "reasoningcontent"
            | "encryptedcontent"
            | "redactedthinking"
            | "authorization"
            | "cookie"
            | "cookies"
            | "token"
    ) {
        return true;
    }
    if norm.contains("apikey")
        || norm.contains("secret")
        || norm.contains("password")
        || norm.contains("passwd")
        || norm.contains("credential")
        || norm.contains("privatekey")
        || norm.contains("accesskey")
        || norm.contains("sessionkey")
        || norm.contains("bearer")
    {
        return true;
    }
    if (norm.ends_with("token") || norm.ends_with("tokens")) && val.is_string() {
        return true;
    }
    false
}

fn is_content_bearing_key(key: &str) -> bool {
    let norm = normalize_key(key);
    matches!(
        norm.as_str(),
        "content"
            | "rawcontent"
            | "text"
            | "prompt"
            | "message"
            | "body"
            | "title"
            | "messagetitle"
            | "lastuserinput"
            | "argumentsjson"
            | "args"
            | "arguments"
            | "input"
            | "rawinput"
            | "rawoutput"
            | "output"
    )
}

fn sanitize_value(
    val: &Value,
    path: &str,
    excluded: &mut Vec<String>,
    restrict_content: bool,
) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let child_path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                if is_sensitive_key(k, v) || (restrict_content && is_content_bearing_key(k)) {
                    if !v.is_null() {
                        push_unique(excluded, child_path);
                    }
                    continue;
                }
                out.insert(
                    k.clone(),
                    sanitize_value(v, &child_path, excluded, restrict_content),
                );
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    sanitize_value(item, &format!("{path}[{i}]"), excluded, restrict_content)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn collect_extra_fields(
    obj: &Map<String, Value>,
    handled: &[&str],
    path_prefix: &str,
    excluded: &mut Vec<String>,
    restrict_content: bool,
) -> Map<String, Value> {
    let mut extra = Map::new();
    for (k, v) in obj {
        if handled.contains(&k.as_str()) {
            continue;
        }
        let full_path = if path_prefix.is_empty() {
            k.clone()
        } else {
            format!("{path_prefix}.{k}")
        };
        if is_sensitive_key(k, v) || (restrict_content && is_content_bearing_key(k)) {
            if !v.is_null() {
                push_unique(excluded, full_path);
            }
            continue;
        }
        extra.insert(
            k.clone(),
            sanitize_value(v, &full_path, excluded, restrict_content),
        );
    }
    extra
}

fn parse_tool_calls(v: &Value, excluded: &mut Vec<String>) -> Result<Vec<Value>> {
    match v.get("tool_calls") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let obj = item.as_object().ok_or("invalid AGY tool_calls entry")?;
                let name = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or("AGY tool_calls entry missing name")?;
                let call_id = validate_opt_str(obj.get("id"), "tool_calls[].id")?;
                let args = match obj.get("args") {
                    None => Value::Null,
                    Some(raw_args) => {
                        sanitize_value(raw_args, &format!("tool_calls[{idx}].args"), excluded, false)
                    }
                };
                let extra_fields = collect_extra_fields(
                    obj,
                    &["id", "name", "args"],
                    &format!("tool_calls[{idx}]"),
                    excluded,
                    false,
                );
                out.push(json!({
                    "id": call_id,
                    "name": name,
                    "args": args,
                    "extra_fields": extra_fields,
                }));
            }
            Ok(out)
        }
        Some(_) => Err("invalid AGY tool_calls array".into()),
    }
}

struct ParsedSystemMessage {
    sender: Option<String>,
    priority: Option<String>,
    message_timestamp: Option<String>,
    verified_coordinator: bool,
    content: Option<String>,
    excluded: bool,
}

fn parse_message_envelope(inner: &str) -> Option<(&str, &str, &str, &str)> {
    let rest = inner.strip_prefix("[Message] ")?;
    let (ts_tok, rest) = rest.split_once(' ')?;
    let timestamp = ts_tok.strip_prefix("timestamp=")?;
    let (sender_tok, rest) = rest.split_once(' ')?;
    let sender = sender_tok.strip_prefix("sender=")?;
    let (prio_tok, rest) = rest.split_once(' ')?;
    let priority = prio_tok.strip_prefix("priority=")?;
    let content = rest.strip_prefix("content=")?;
    if timestamp.is_empty() || sender.is_empty() || priority.is_empty() {
        return None;
    }
    Some((timestamp, sender, priority, content))
}

fn parse_system_message(raw: &str, ancestors: &[String]) -> ParsedSystemMessage {
    let after_prefix = raw
        .strip_prefix(SYS_PREFIX)
        .map(str::trim_start)
        .unwrap_or(raw.trim_start());
    let trimmed = after_prefix.trim_end();
    let parsed = after_prefix
        .starts_with("<SYSTEM_MESSAGE>")
        .then(|| {
            trimmed
                .strip_prefix("<SYSTEM_MESSAGE>")
                .and_then(|s| s.strip_suffix("</SYSTEM_MESSAGE>"))
                .map(|s| s.strip_prefix('\n').unwrap_or(s))
                .map(|s| s.strip_suffix('\n').unwrap_or(s))
                .and_then(parse_message_envelope)
        })
        .flatten();

    match parsed {
        Some((ts, sender, priority, body)) if ancestors.iter().any(|a| a == sender) => {
            ParsedSystemMessage {
                sender: Some(sender.to_owned()),
                priority: Some(priority.to_owned()),
                message_timestamp: Some(ts.to_owned()),
                verified_coordinator: true,
                content: Some(body.to_owned()),
                excluded: false,
            }
        }
        Some((ts, sender, priority, _)) => ParsedSystemMessage {
            sender: (sender == "system").then(|| "system".to_owned()),
            priority: Some(priority.to_owned()),
            message_timestamp: Some(ts.to_owned()),
            verified_coordinator: false,
            content: None,
            excluded: true,
        },
        None => ParsedSystemMessage {
            sender: None,
            priority: None,
            message_timestamp: None,
            verified_coordinator: false,
            content: None,
            excluded: true,
        },
    }
}

fn strip_tag_blocks(
    input: &str,
    open_tag: &str,
    close_tag: &str,
    sibling_open_tags: &[&str],
    reason: &str,
    excluded: &mut Vec<String>,
) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut stripped = false;
    while let Some(start) = rest.find(open_tag) {
        stripped = true;
        out.push_str(&rest[..start]);
        let after_open = &rest[start + open_tag.len()..];
        if let Some(end) = after_open.find(close_tag) {
            rest = &after_open[end + close_tag.len()..];
        } else {
            let next_tag = sibling_open_tags
                .iter()
                .filter_map(|tag| after_open.find(tag))
                .min();
            match next_tag {
                Some(pos) => rest = &after_open[pos..],
                None => {
                    rest = "";
                    break;
                }
            }
        }
    }
    out.push_str(rest);
    if stripped {
        push_unique(excluded, reason);
    }
    out
}

fn strip_wrapper_blocks(raw: &str, excluded: &mut Vec<String>) -> String {
    let s = strip_tag_blocks(
        raw,
        "<ADDITIONAL_METADATA>",
        "</ADDITIONAL_METADATA>",
        &["<USER_SETTINGS_CHANGE>"],
        "additional_metadata",
        excluded,
    );
    strip_tag_blocks(
        &s,
        "<USER_SETTINGS_CHANGE>",
        "</USER_SETTINGS_CHANGE>",
        &["<ADDITIONAL_METADATA>"],
        "user_settings_change",
        excluded,
    )
}

fn extract_user_input(raw: &str, excluded: &mut Vec<String>) -> String {
    if let Some(start) = raw.find("<USER_REQUEST>") {
        let after_open = start + "<USER_REQUEST>".len();
        let search = &raw[after_open..];
        // Prefer the closing tag immediately followed by known AGY wrappers or EOF so a literal
        // `</USER_REQUEST>` inside `<ADDITIONAL_METADATA>` cannot pull wrapper content into body.
        let end_rel = search
            .rmatch_indices("</USER_REQUEST>")
            .find(|(pos, _)| {
                let rem = search[pos + "</USER_REQUEST>".len()..].trim_start();
                rem.is_empty()
                    || rem.starts_with("<ADDITIONAL_METADATA>")
                    || rem.starts_with("<USER_SETTINGS_CHANGE>")
            })
            .map(|(pos, _)| pos)
            .or_else(|| search.find("</USER_REQUEST>"));
        if let Some(end_rel) = end_rel {
            let end = after_open + end_rel;
            let head = strip_wrapper_blocks(&raw[..start], excluded);
            if !head.trim().is_empty() {
                push_unique(excluded, "system_prefix");
            }
            let inner = &raw[after_open..end];
            let body = inner.strip_prefix('\n').unwrap_or(inner);
            let body = body.strip_suffix('\n').unwrap_or(body);
            let body = strip_wrapper_blocks(body, excluded);
            let tail = strip_wrapper_blocks(&raw[end + "</USER_REQUEST>".len()..], excluded);
            if !tail.trim().is_empty() {
                push_unique(excluded, "unrecognized_wrapper");
            }
            return body;
        }
    }
    let before_len = excluded.len();
    let cleaned = strip_wrapper_blocks(raw, excluded);
    let cleaned = if let Some(rest) = cleaned.strip_prefix(SYS_PREFIX) {
        push_unique(excluded, "system_prefix");
        rest.trim_start()
    } else {
        cleaned.as_str()
    };
    if excluded.len() == before_len {
        raw.to_owned()
    } else {
        cleaned.trim_matches('\n').to_owned()
    }
}

fn parse_transcript_step(v: &Value, ancestors: &[String]) -> Result<Value> {
    let obj = v.as_object().ok_or("invalid AGY transcript step object")?;
    let step_num = v["step_index"]
        .as_u64()
        .ok_or("invalid AGY transcript step_index")?;
    let step_type = v["type"].as_str().ok_or("invalid AGY transcript type")?;
    let status = v["status"].as_str().ok_or("invalid AGY transcript status")?;
    let source = v["source"].as_str().ok_or("invalid AGY transcript source")?;
    let created_at = v["created_at"]
        .as_str()
        .ok_or("invalid AGY transcript created_at")?;
    let model = validate_opt_str(v.get("model"), "model")?;
    let input_tokens = optional_u64(v, "input_tokens")?;
    let output_tokens = optional_u64(v, "output_tokens")?;
    let cache_read_tokens = optional_u64(v, "cache_read_tokens")?;
    let error = optional_error_string(v)?;
    let truncated_fields = string_array(v, "truncated_fields")?;
    let has_thinking = v.get("thinking").is_some_and(|t| !t.is_null());

    let mut excluded_fields: Vec<String> = Vec::new();
    if has_thinking {
        push_unique(&mut excluded_fields, "thinking");
    }
    let mut sender: Option<String> = None;
    let mut priority: Option<String> = None;
    let mut message_timestamp: Option<String> = None;
    let mut verified_coordinator: Option<bool> = None;
    let mut tool_calls: Vec<Value> = Vec::new();
    let content: Option<String>;
    let mut handled_keys: Vec<&'static str> = vec![
        "step_index",
        "type",
        "status",
        "source",
        "created_at",
        "model",
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "error",
        "truncated_fields",
        "thinking",
        "content",
    ];
    let mut restrict_content = false;
    let mut extra_text: Option<String> = None;

    match step_type {
        "PLANNER_RESPONSE" | "CORTEX_STEP_TYPE_PLANNER_RESPONSE" => {
            content = validate_opt_str(v.get("content"), "content")?.map(str::to_owned);
            tool_calls = parse_tool_calls(v, &mut excluded_fields)?;
            handled_keys.push("tool_calls");
        }
        "SYSTEM_MESSAGE" | "CORTEX_STEP_TYPE_SYSTEM_MESSAGE" => {
            let raw = validate_opt_str(v.get("content"), "content")?.unwrap_or("");
            let parsed = parse_system_message(raw, ancestors);
            sender = parsed.sender;
            priority = parsed.priority;
            message_timestamp = parsed.message_timestamp;
            verified_coordinator = Some(parsed.verified_coordinator);
            content = parsed.content;
            if parsed.excluded {
                push_unique(&mut excluded_fields, "content");
                restrict_content = true;
                if v.get("tool_calls").is_some_and(|t| !t.is_null()) {
                    push_unique(&mut excluded_fields, "tool_calls");
                }
                if v.get("text").is_some_and(|t| !t.is_null()) {
                    push_unique(&mut excluded_fields, "text");
                }
                handled_keys.extend(["tool_calls", "text"]);
            } else {
                tool_calls = parse_tool_calls(v, &mut excluded_fields)?;
                handled_keys.push("tool_calls");
            }
        }
        "USER_INPUT" | "CORTEX_STEP_TYPE_USER_INPUT" => {
            let raw_content = validate_opt_str(v.get("content"), "content")?;
            let raw_text = validate_opt_str(v.get("text"), "text")?;
            let primary = raw_content.or(raw_text);
            content = primary.map(|s| extract_user_input(s, &mut excluded_fields));
            if let (Some(c), Some(t)) = (raw_content, raw_text)
                && t != c
            {
                extra_text = Some(extract_user_input(t, &mut excluded_fields));
            }
            handled_keys.push("text");
            if v.get("tool_calls").is_some_and(|t| !t.is_null()) {
                tool_calls = parse_tool_calls(v, &mut excluded_fields)?;
            }
            handled_keys.push("tool_calls");
        }
        "GENERIC" | "CORTEX_STEP_TYPE_GENERIC" => {
            content = validate_opt_str(v.get("content"), "content")?.map(str::to_owned);
            tool_calls = parse_tool_calls(v, &mut excluded_fields)?;
            handled_keys.push("tool_calls");
        }
        _ => {
            content = None;
            restrict_content = true;
            if v.get("content").is_some_and(|c| !c.is_null()) {
                push_unique(&mut excluded_fields, "content");
            }
            if v.get("text").is_some_and(|t| !t.is_null()) {
                push_unique(&mut excluded_fields, "text");
            }
            if v.get("tool_calls").is_some_and(|t| !t.is_null()) {
                push_unique(&mut excluded_fields, "tool_calls");
            }
            handled_keys.extend(["text", "tool_calls"]);
        }
    }

    let mut extra_fields = collect_extra_fields(
        obj,
        &handled_keys,
        "",
        &mut excluded_fields,
        restrict_content,
    );
    if let Some(t) = extra_text {
        extra_fields.insert("text".to_owned(), Value::String(t));
    }

    let step = json!({
        "step": step_num,
        "type": step_type,
        "status": status,
        "source": source,
        "created_at": created_at,
        "model": model,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "cache_read_tokens": cache_read_tokens,
        "sender": sender,
        "priority": priority,
        "message_timestamp": message_timestamp,
        "verified_coordinator": verified_coordinator,
        "content": content,
        "tool_calls": tool_calls,
        "error": error,
        "has_thinking": has_thinking,
        "truncated_fields": truncated_fields,
        "excluded_fields": excluded_fields,
        "extra_fields": extra_fields,
    });
    if !TRANSCRIPT_STEP.accepts(&step) {
        return Err("invalid AGY full transcript step".into());
    }
    Ok(step)
}

fn summarize_lifecycle(last: Option<&Value>, latest_model: Option<String>) -> Value {
    let Some(last) = last else {
        return json!({
            "state": "empty",
            "last_step": null,
            "last_step_type": null,
            "last_step_status": null,
            "pending_tool_calls": false,
            "latest_model": null,
        });
    };
    let last_type = last["type"].as_str().unwrap_or("");
    let last_status = last["status"].as_str().unwrap_or("");
    let is_planner = matches!(
        last_type,
        "PLANNER_RESPONSE" | "CORTEX_STEP_TYPE_PLANNER_RESPONSE"
    );
    let is_done = last_status == "DONE";
    let has_tools = last["tool_calls"]
        .as_array()
        .is_some_and(|calls| !calls.is_empty());
    let pending_tool_calls = (is_planner && has_tools) || (!is_done && last_status != "ERROR");
    let state = if is_planner && is_done && !has_tools {
        "completed"
    } else if last_status == "ERROR" {
        "error"
    } else {
        "in_flight"
    };
    json!({
        "state": state,
        "last_step": last["step"],
        "last_step_type": last_type,
        "last_step_status": last_status,
        "pending_tool_calls": pending_tool_calls,
        "latest_model": latest_model,
    })
}

struct TranscriptPage {
    page: Vec<Value>,
    scanned_steps: usize,
    total_steps: Option<u64>,
    has_more: bool,
    next_offset: Option<u64>,
    truncated: bool,
    truncation_reason: Option<&'static str>,
    lifecycle: Value,
}

fn read_transcript_page(
    mut input: impl BufRead,
    ancestors: &[String],
    offset: usize,
    limit: usize,
    max_lines: usize,
    max_bytes: u64,
) -> Result<TranscriptPage> {
    let mut buf = Vec::new();
    let mut bytes_read: u64 = 0;
    let mut scanned_steps: usize = 0;
    let mut page: Vec<Value> = Vec::with_capacity(limit.min(DEFAULT_PAGE_LIMIT));
    let mut last_step: Option<Value> = None;
    let mut latest_model: Option<String> = None;
    let mut cap_reason: Option<&'static str> = None;

    loop {
        buf.clear();
        let n = input.by_ref().take(LIMIT + 1).read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        if buf.len() as u64 > LIMIT {
            return Err("oversized AGY record".into());
        }
        if scanned_steps >= max_lines {
            cap_reason = Some("max_lines");
            break;
        }
        let next_bytes = bytes_read.saturating_add(buf.len() as u64);
        if next_bytes > max_bytes {
            cap_reason = Some("max_bytes");
            break;
        }
        let raw: Value = serde_json::from_slice(&buf)?;
        let step = parse_transcript_step(&raw, ancestors)?;
        bytes_read = next_bytes;
        if let Some(model) = step["model"].as_str() {
            latest_model = Some(model.to_owned());
        }
        if scanned_steps >= offset && page.len() < limit {
            page.push(step.clone());
        }
        last_step = Some(step);
        scanned_steps += 1;
    }

    let lifecycle = summarize_lifecycle(last_step.as_ref(), latest_model);
    if let Some(reason) = cap_reason {
        if offset >= scanned_steps {
            return Err(format!(
                "requested --offset {offset} exceeds transcript scan bound ({reason}, {scanned_steps} steps)"
            )
            .into());
        }
        let end = offset + page.len();
        return Ok(TranscriptPage {
            page,
            scanned_steps,
            total_steps: None,
            has_more: true,
            next_offset: (end < scanned_steps).then_some(end as u64),
            truncated: true,
            truncation_reason: Some(reason),
            lifecycle,
        });
    }

    let end = offset.saturating_add(page.len());
    let has_more = end < scanned_steps;
    Ok(TranscriptPage {
        page,
        scanned_steps,
        total_steps: Some(scanned_steps as u64),
        has_more,
        next_offset: has_more.then_some(end as u64),
        truncated: has_more,
        truncation_reason: has_more.then_some("page"),
        lifecycle,
    })
}

fn root_transcript(m: &ArgMatches) -> Result<Output> {
    let session = id(m, "session")?;
    let (offset, limit) = parse_page_args(m)?;
    let raw_project = m
        .get_one::<String>("project")
        .ok_or("missing --project directory")?;
    let (project, _, _) = verify_project_and_neutral(raw_project)?;
    let (home, brain) = resolve_authoritative_profile()?;
    if !find_parents_of(&brain, session)?.is_empty() {
        return Err(
            "session is a spawned child conversation; use conversation subagent transcript with --parent"
                .into(),
        );
    }
    verify_root_session_in_project(&project, &home, session)?;
    let logs = directory(&brain, &[session, ".system_generated", "logs"])?;
    let file_reader = reader(&logs.join("transcript_full.jsonl"))?;
    let res = read_transcript_page(
        file_reader,
        &[],
        offset,
        limit,
        MAX_TRANSCRIPT_LINES,
        MAX_TRANSCRIPT_BYTES,
    )?;

    Ok(Output::Json(json!({
        "project": project,
        "session": session,
        "lifecycle": res.lifecycle,
        "offset": offset,
        "limit": limit,
        "total_steps": res.total_steps,
        "scanned_steps": res.scanned_steps,
        "has_more": res.has_more,
        "next_offset": res.next_offset,
        "truncated": res.truncated,
        "truncation_reason": res.truncation_reason,
        "steps": res.page,
    })))
}

fn transcript(m: &ArgMatches) -> Result<Output> {
    let scoped = verify_scoped_target(m)?;
    let logs = directory(&scoped.brain, &[scoped.child, ".system_generated", "logs"])?;
    let file_reader = reader(&logs.join("transcript_full.jsonl"))?;
    let res = read_transcript_page(
        file_reader,
        &scoped.ancestors,
        scoped.offset,
        scoped.limit,
        MAX_TRANSCRIPT_LINES,
        MAX_TRANSCRIPT_BYTES,
    )?;
    let (type_name, role, _) = extract_descriptor_meta(&scoped.descriptor)?;

    Ok(Output::Json(json!({
        "project": scoped.project,
        "root": scoped.root,
        "parent": scoped.parent,
        "child": scoped.child,
        "ancestors": scoped.ancestors,
        "registry_state": scoped.descriptor["state"].as_str(),
        "spawn_step": scoped.descriptor["spawnStepIndex"].as_u64(),
        "type_name": type_name,
        "role": role,
        "lifecycle": res.lifecycle,
        "offset": scoped.offset,
        "limit": scoped.limit,
        "total_steps": res.total_steps,
        "scanned_steps": res.scanned_steps,
        "has_more": res.has_more,
        "next_offset": res.next_offset,
        "truncated": res.truncated,
        "truncation_reason": res.truncation_reason,
        "steps": res.page,
    })))
}

fn load_read_receipts(dir: &Path) -> Result<(bool, HashMap<String, bool>)> {
    let read_path = dir.join("read.json");
    match read_path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok((false, HashMap::new())),
        Err(e) => return Err(e.into()),
        Ok(_) => {}
    }
    let mut data = Vec::new();
    reader(&read_path)?
        .take(MAX_MESSAGE_BYTES + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > MAX_MESSAGE_BYTES {
        return Err("oversized AGY messages read.json".into());
    }
    let v: Value = serde_json::from_slice(&data)?;
    let obj = v
        .as_object()
        .ok_or("invalid AGY messages read.json object")?;
    let mut map = HashMap::with_capacity(obj.len());
    for (k, val) in obj {
        let flag = val
            .as_bool()
            .ok_or("invalid AGY messages read.json boolean value")?;
        map.insert(k.clone(), flag);
    }
    Ok((true, map))
}

fn parse_mailbox_message(
    path: &Path,
    msg_id: &str,
    child: &str,
    ancestors: &[String],
    read_map: &HashMap<String, bool>,
) -> Result<Value> {
    let mut data = Vec::new();
    reader(path)?
        .take(MAX_MESSAGE_BYTES + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > MAX_MESSAGE_BYTES {
        return Err("oversized AGY message file".into());
    }
    let v: Value = serde_json::from_slice(&data)?;
    let obj = v.as_object().ok_or("invalid AGY mailbox message object")?;
    if v["id"].as_str() != Some(msg_id) {
        return Err("AGY message ID mismatch".into());
    }
    if v["recipient"].as_str() != Some(child) {
        return Err("AGY message recipient mismatch".into());
    }
    let sender = v["sender"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("AGY message missing sender")?;
    let priority = v["priority"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("AGY message missing priority")?;
    let timestamp = v["timestamp"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("AGY message missing timestamp")?;

    let verified_coordinator = ancestors.iter().any(|a| a == sender);
    let mut excluded_fields: Vec<String> = Vec::new();
    let mut extra_fields = collect_extra_fields(
        obj,
        &[
            "id",
            "sender",
            "recipient",
            "priority",
            "timestamp",
            "content",
            "renderDetails",
            "sourceMetadata",
        ],
        "",
        &mut excluded_fields,
        !verified_coordinator,
    );

    let (content, title, content_excluded): (Option<&str>, Option<&str>, bool) =
        if verified_coordinator {
            let body = v["content"]
                .as_str()
                .ok_or("AGY message missing content string")?;
            let title = match v.get("renderDetails") {
                None | Some(Value::Null) => None,
                Some(Value::Object(map)) => {
                    let extra_render = collect_extra_fields(
                        map,
                        &["messageTitle"],
                        "renderDetails",
                        &mut excluded_fields,
                        false,
                    );
                    if !extra_render.is_empty() {
                        extra_fields
                            .insert("renderDetails".to_owned(), Value::Object(extra_render));
                    }
                    validate_opt_str(map.get("messageTitle"), "renderDetails.messageTitle")?
                }
                Some(_) => return Err("invalid AGY message renderDetails".into()),
            };
            (Some(body), title, false)
        } else {
            push_unique(&mut excluded_fields, "content");
            push_unique(&mut excluded_fields, "title");
            match v.get("renderDetails") {
                None | Some(Value::Null) => {}
                Some(Value::Object(map)) => {
                    for (k, val) in map {
                        if k != "messageTitle" && !val.is_null() {
                            push_unique(&mut excluded_fields, format!("renderDetails.{k}"));
                        }
                    }
                }
                Some(_) => return Err("invalid AGY message renderDetails".into()),
            }
            (None, None, true)
        };

    let (
        content_kind,
        source_conversation_id,
        root_conversation_id,
        source_step_index,
        source_tool_call_id,
        source_tool_name,
    ) = match v.get("sourceMetadata") {
        None | Some(Value::Null) => (None, None, None, None, None, None),
        Some(Value::Object(meta)) => {
            let restrict = !verified_coordinator;
            let mut extra_source = collect_extra_fields(
                meta,
                &[
                    "contentKind",
                    "conversationId",
                    "rootConversationId",
                    "stepIndex",
                    "tool",
                ],
                "sourceMetadata",
                &mut excluded_fields,
                restrict,
            );
            let tool_call = match meta.get("tool") {
                None | Some(Value::Null) => None,
                Some(Value::Object(tool_obj)) => {
                    let mut extra_tool = collect_extra_fields(
                        tool_obj,
                        &["toolCall"],
                        "sourceMetadata.tool",
                        &mut excluded_fields,
                        restrict,
                    );
                    let tc_opt = match tool_obj.get("toolCall") {
                        None | Some(Value::Null) => None,
                        Some(Value::Object(tc)) => {
                            let extra_tc = collect_extra_fields(
                                tc,
                                &["id", "name"],
                                "sourceMetadata.tool.toolCall",
                                &mut excluded_fields,
                                restrict,
                            );
                            if !extra_tc.is_empty() {
                                extra_tool.insert("toolCall".to_owned(), Value::Object(extra_tc));
                            }
                            Some(tc)
                        }
                        Some(_) => return Err("invalid AGY message sourceMetadata.tool.toolCall".into()),
                    };
                    if !extra_tool.is_empty() {
                        extra_source.insert("tool".to_owned(), Value::Object(extra_tool));
                    }
                    tc_opt
                }
                Some(_) => return Err("invalid AGY message sourceMetadata.tool".into()),
            };
            if !extra_source.is_empty() {
                extra_fields.insert("sourceMetadata".to_owned(), Value::Object(extra_source));
            }
            (
                validate_opt_str(meta.get("contentKind"), "sourceMetadata.contentKind")?,
                validate_opt_str(meta.get("conversationId"), "sourceMetadata.conversationId")?,
                validate_opt_str(
                    meta.get("rootConversationId"),
                    "sourceMetadata.rootConversationId",
                )?,
                optional_u64(&Value::Object(meta.clone()), "stepIndex")?,
                tool_call
                    .map(|tc| validate_opt_str(tc.get("id"), "toolCall.id"))
                    .transpose()?
                    .flatten(),
                tool_call
                    .map(|tc| validate_opt_str(tc.get("name"), "toolCall.name"))
                    .transpose()?
                    .flatten(),
            )
        }
        Some(_) => return Err("invalid AGY message sourceMetadata".into()),
    };

    let item = json!({
        "id": msg_id,
        "sender": sender,
        "recipient": child,
        "priority": priority,
        "timestamp": timestamp,
        "title": title,
        "content": content,
        "verified_coordinator": verified_coordinator,
        "content_excluded": content_excluded,
        "read": read_map.get(msg_id).copied(),
        "content_kind": content_kind,
        "source_conversation_id": source_conversation_id,
        "root_conversation_id": root_conversation_id,
        "source_step_index": source_step_index,
        "source_tool_call_id": source_tool_call_id,
        "source_tool_name": source_tool_name,
        "excluded_fields": excluded_fields,
        "extra_fields": extra_fields,
    });
    if !MAILBOX_MESSAGE.accepts(&item) {
        return Err("invalid AGY mailbox message".into());
    }
    Ok(item)
}

struct MessagesPage {
    page: Vec<Value>,
    read_state_present: bool,
    scanned_messages: usize,
    total_messages: Option<u64>,
    has_more: bool,
    next_offset: Option<u64>,
    truncated: bool,
    truncation_reason: Option<&'static str>,
}

fn read_messages_page(
    sys_gen: &Path,
    child: &str,
    ancestors: &[String],
    offset: usize,
    limit: usize,
    max_files: usize,
) -> Result<MessagesPage> {
    let mut items = Vec::new();
    let mut read_state_present = false;
    let mut hit_max_files = false;

    match sys_gen.join("messages").symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
        Ok(_) => {
            let msg_dir = directory(sys_gen, &["messages"])?;
            let (has_read, read_map) = load_read_receipts(&msg_dir)?;
            read_state_present = has_read;
            for entry in fs::read_dir(&msg_dir)? {
                let path = entry?.path();
                if path.extension().is_none_or(|s| s != "json") {
                    continue;
                }
                let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
                    return Err("invalid AGY message filename".into());
                };
                if file_name == "read.json" {
                    continue;
                }
                let msg_id = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| super::super::valid_id(s))
                    .ok_or("invalid AGY message UUID filename")?;
                if items.len() >= max_files {
                    hit_max_files = true;
                    break;
                }
                items.push(parse_mailbox_message(
                    &path,
                    msg_id,
                    child,
                    ancestors,
                    &read_map,
                )?);
            }
        }
    }

    items.sort_by(|a, b| {
        (
            a["timestamp"].as_str(),
            a["source_step_index"].as_u64().unwrap_or(u64::MAX),
            a["id"].as_str(),
        )
            .cmp(&(
                b["timestamp"].as_str(),
                b["source_step_index"].as_u64().unwrap_or(u64::MAX),
                b["id"].as_str(),
            ))
    });

    let scanned_messages = items.len();
    if hit_max_files && offset >= scanned_messages {
        return Err(format!(
            "requested --offset {offset} exceeds message scan bound (max_files, {scanned_messages} messages)"
        )
        .into());
    }
    let start = offset.min(scanned_messages);
    let end = start.saturating_add(limit).min(scanned_messages);
    let page = items[start..end].to_vec();

    if hit_max_files {
        return Ok(MessagesPage {
            page,
            read_state_present,
            scanned_messages,
            total_messages: None,
            has_more: true,
            next_offset: (end < scanned_messages).then_some(end as u64),
            truncated: true,
            truncation_reason: Some("max_files"),
        });
    }

    let has_more = end < scanned_messages;
    Ok(MessagesPage {
        page,
        read_state_present,
        scanned_messages,
        total_messages: Some(scanned_messages as u64),
        has_more,
        next_offset: has_more.then_some(end as u64),
        truncated: has_more,
        truncation_reason: has_more.then_some("page"),
    })
}

fn messages(m: &ArgMatches) -> Result<Output> {
    let scoped = verify_scoped_target(m)?;
    let sys_gen = directory(&scoped.brain, &[scoped.child, ".system_generated"])?;
    let res = read_messages_page(
        &sys_gen,
        scoped.child,
        &scoped.ancestors,
        scoped.offset,
        scoped.limit,
        MAX_MESSAGE_FILES,
    )?;

    Ok(Output::Json(json!({
        "project": scoped.project,
        "root": scoped.root,
        "parent": scoped.parent,
        "child": scoped.child,
        "ancestors": scoped.ancestors,
        "read_state_present": res.read_state_present,
        "offset": scoped.offset,
        "limit": scoped.limit,
        "total_messages": res.total_messages,
        "scanned_messages": res.scanned_messages,
        "has_more": res.has_more,
        "next_offset": res.next_offset,
        "truncated": res.truncated,
        "truncation_reason": res.truncation_reason,
        "messages": res.page,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const ROOT_ID: &str = "11111111-1111-4111-8111-111111111111";
    const CHILD_ID: &str = "22222222-2222-4222-8222-222222222222";

    fn step_line(idx: u64, content: &str) -> String {
        json!({
            "step_index": idx,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "source": "MODEL",
            "created_at": "2026-12-20T00:00:00Z",
            "content": content,
        })
        .to_string()
    }

    #[test]
    fn extract_user_input_handles_leading_newline_spoofed_close_and_fallback() {
        let mut excluded = Vec::new();
        assert_eq!(
            extract_user_input("<USER_REQUEST>\nLEADING_ONLY</USER_REQUEST>", &mut excluded),
            "LEADING_ONLY"
        );
        assert!(excluded.is_empty());

        let mut excluded = Vec::new();
        let spoofed = "<USER_REQUEST>\nPROMPT\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\n</USER_REQUEST>\nCTX_SECRET\n</ADDITIONAL_METADATA>";
        assert_eq!(extract_user_input(spoofed, &mut excluded), "PROMPT");
        assert_eq!(excluded, vec!["additional_metadata"]);

        let mut excluded = Vec::new();
        let no_req = "PLAIN_TEXT\n<ADDITIONAL_METADATA>\nCTX_SECRET\n</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\nINTERNAL\n</USER_SETTINGS_CHANGE>";
        let got = extract_user_input(no_req, &mut excluded);
        assert_eq!(got, "PLAIN_TEXT");
        assert_eq!(excluded, vec!["additional_metadata", "user_settings_change"]);

        let mut excluded = Vec::new();
        let unclosed = "PLAIN_TEXT\n<ADDITIONAL_METADATA>\nUNCLOSED_SECRET";
        assert_eq!(extract_user_input(unclosed, &mut excluded), "PLAIN_TEXT");
        assert_eq!(excluded, vec!["additional_metadata"]);
    }

    #[test]
    fn bounded_transcript_scan_returns_page_with_explicit_truncation_when_cap_hit() {
        let lines = (0..5)
            .map(|i| step_line(i, &format!("STEP_{i}")))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let ancestors = vec![ROOT_ID.to_owned()];

        // Hit max_lines=3 with --offset 0 --limit 2 -> succeeds with explicit cap disclosure.
        let page = read_transcript_page(Cursor::new(lines.as_bytes()), &ancestors, 0, 2, 3, 1024 * 1024).unwrap();
        assert_eq!(page.page.len(), 2);
        assert_eq!(page.scanned_steps, 3);
        assert_eq!(page.total_steps, None);
        assert!(page.has_more);
        assert_eq!(page.next_offset, Some(2));
        assert!(page.truncated);
        assert_eq!(page.truncation_reason, Some("max_lines"));

        // --offset >= scanned_steps fails closed rather than pretending EOF.
        assert!(read_transcript_page(Cursor::new(lines.as_bytes()), &ancestors, 3, 2, 3, 1024 * 1024).is_err());

        // Hit max_bytes before EOF -> explicit max_bytes truncation.
        let two_lines_len = lines.lines().take(2).map(|l| l.len() + 1).sum::<usize>() as u64;
        let byte_capped =
            read_transcript_page(Cursor::new(lines.as_bytes()), &ancestors, 0, 1, 100, two_lines_len).unwrap();
        assert_eq!(byte_capped.page.len(), 1);
        assert_eq!(byte_capped.scanned_steps, 2);
        assert_eq!(byte_capped.total_steps, None);
        assert_eq!(byte_capped.next_offset, Some(1));
        assert_eq!(byte_capped.truncation_reason, Some("max_bytes"));
    }

    #[test]
    fn bounded_messages_scan_returns_page_with_explicit_truncation_when_cap_hit() {
        let dir = std::env::temp_dir().join(format!("harnctl-msg-cap-{}", std::process::id()));
        let msg_dir = dir.join(".system_generated").join("messages");
        fs::create_dir_all(&msg_dir).unwrap();
        for (idx, id) in [
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
            "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
        ]
        .iter()
        .enumerate()
        {
            fs::write(
                msg_dir.join(format!("{id}.json")),
                json!({
                    "id": id,
                    "sender": ROOT_ID,
                    "recipient": CHILD_ID,
                    "priority": "MESSAGE_PRIORITY_HIGH",
                    "timestamp": format!("2026-12-20T00:00:0{idx}Z"),
                    "content": format!("MSG_{idx}"),
                })
                .to_string(),
            )
            .unwrap();
        }
        let sys_gen = dir.join(".system_generated");
        let ancestors = vec![ROOT_ID.to_owned()];
        let capped = read_messages_page(&sys_gen, CHILD_ID, &ancestors, 0, 1, 2).unwrap();
        assert_eq!(capped.page.len(), 1);
        assert_eq!(capped.scanned_messages, 2);
        assert_eq!(capped.total_messages, None);
        assert!(capped.has_more);
        assert_eq!(capped.next_offset, Some(1));
        assert!(capped.truncated);
        assert_eq!(capped.truncation_reason, Some("max_files"));
        assert!(read_messages_page(&sys_gen, CHILD_ID, &ancestors, 2, 1, 2).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
