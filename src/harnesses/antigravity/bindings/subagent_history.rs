use super::super::acp::acp_child::{
    ChildTarget, find_parents_of, resolve_authoritative_profile, resolve_brain_profile,
    verify_child_ancestry, verify_project_and_neutral,
};
use super::super::acp::verify_root_session_in_project;
use super::{LIMIT, directory, id, parse_u64_arg, reader, validate_opt_str};
use crate::harnesses::history as projection;
use crate::core::{Binding, Output, Target, Result, contract::*};
use clap::Arg;
use crate::core::Inputs;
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

const TRANSCRIPT_STEP: Shape = Shape::Object(&[
    ("redacted", Shape::Boolean),
    ("excluded_fields", Shape::Array(&Shape::String)),
    ("exclusion_reasons", Shape::Object(&[])),
    ("record", Shape::Object(&[])),
]);

const MAILBOX_MESSAGE: Shape = Shape::Object(&[
    ("read", Shape::Nullable(&Shape::Boolean)),
    ("verified_coordinator", Shape::Boolean),
    ("redacted", Shape::Boolean),
    ("excluded_fields", Shape::Array(&Shape::String)),
    ("exclusion_reasons", Shape::Object(&[])),
    ("record", Shape::Object(&[])),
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

pub(in super::super) const ROOT_TEXT: Binding = projection::text(
        "conversation session text",
        || projection::text_args(projection::Source::Antigravity),
        &Target::Call(|m| projection::messages(projection::Source::Antigravity, m, root_transcript)),
    );

pub(in super::super) const ROOT_TRANSCRIPT: Binding = Binding::new(
    "session.transcript",
    "Read scoped full transcript steps for a verified root conversation, preserving sanitized native step records and explicit exclusions",
    &Target::Call(root_transcript),
)
.bind(Contract::read(
    "conversation transcript",
    scoped_root_args,
    Shape::Object(&[
        ("project", Shape::String),
        ("session", Shape::String),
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
    "Read scoped full transcript steps for a verified child conversation, preserving sanitized native step records and verifiable coordinator messages",
    &Target::Call(transcript),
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
    &Target::Call(messages),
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

struct ScopedTarget<'a> {
    project: String,
    brain: PathBuf,
    parent: &'a str,
    child: &'a str,
    root: String,
    ancestors: Vec<String>,
    offset: usize,
    limit: usize,
}

fn parse_page_args(m: &Inputs) -> Result<(usize, usize)> {
    let offset_u64 = parse_u64_arg(m, "offset", 0)?;
    let offset = usize::try_from(offset_u64).map_err(|_| "--offset out of range")?;
    let limit_u64 = parse_u64_arg(m, "limit", DEFAULT_PAGE_LIMIT as u64)?;
    if !(1..=MAX_PAGE_LIMIT as u64).contains(&limit_u64) {
        return Err("--limit must be 1 to 1024".into());
    }
    Ok((offset, limit_u64 as usize))
}

fn verify_scoped_target(m: &Inputs) -> Result<ScopedTarget<'_>> {
    let child = id(m, "child")?;
    let parent = id(m, "parent")?;
    if child == parent {
        return Err("child session ID cannot equal parent session ID".into());
    }
    let brain = resolve_brain_profile(m.text("brain").map(String::as_str))?;
    let raw_project = m
        .text("project")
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
        offset,
        limit,
    })
}

fn record_exclusion(
    excluded: &mut Vec<String>,
    reasons: &mut Map<String, Value>,
    path: impl Into<String>,
    reason: &'static str,
) {
    let path = path.into();
    if !reasons.contains_key(&path) {
        excluded.push(path.clone());
        reasons.insert(path, Value::String(reason.to_owned()));
    }
}

fn normalize_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn sensitive_field_reason(key: &str, val: &Value) -> Option<&'static str> {
    let norm = normalize_key(key);
    if matches!(
        norm.as_str(),
        "thinking"
            | "thought"
            | "thoughtsignature"
            | "thinkingsignature"
            | "reasoning"
            | "reasoningcontent"
            | "encryptedcontent"
            | "redactedthinking"
    ) {
        return Some("hidden_reasoning");
    }
    if matches!(
        norm.as_str(),
        "authorization"
            | "cookie"
            | "cookies"
            | "token"
            | "credentials"
            | "systemprompt"
            | "systeminstruction"
            | "toolsecret"
    ) || norm.contains("apikey")
        || norm.contains("secret")
        || norm.contains("password")
        || norm.contains("passwd")
        || norm.contains("credential")
        || norm.contains("privatekey")
        || norm.contains("accesskey")
        || norm.contains("sessionkey")
        || norm.contains("bearer")
        || ((norm.ends_with("token") || norm.ends_with("tokens")) && val.is_string())
    {
        return Some("sensitive_field");
    }
    None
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
            | "toolcalls"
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

fn sanitize_value(
    val: &Value,
    path: &str,
    excluded: &mut Vec<String>,
    reasons: &mut Map<String, Value>,
    restrict_reason: Option<&'static str>,
) -> Value {
    match val {
        Value::Object(map) => {
            if is_hidden_reasoning_block(map) {
                let mut had_child = false;
                for (k, v) in map {
                    if !matches!(k.as_str(), "type" | "thought") && !v.is_null() {
                        record_exclusion(
                            excluded,
                            reasons,
                            join_path(path, k),
                            "hidden_reasoning",
                        );
                        had_child = true;
                    }
                }
                if !had_child {
                    let marker = if path.is_empty() { "thought" } else { path };
                    record_exclusion(excluded, reasons, marker, "hidden_reasoning");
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
            for (k, v) in map {
                let child_path = join_path(path, k);
                let field_reason = sensitive_field_reason(k, v).or_else(|| {
                    restrict_reason.filter(|_| is_content_bearing_key(k))
                });
                if let Some(reason) = field_reason {
                    if !v.is_null() {
                        record_exclusion(excluded, reasons, child_path, reason);
                        continue;
                    }
                    out.insert(k.clone(), Value::Null);
                    continue;
                }
                out.insert(
                    k.clone(),
                    sanitize_value(v, &child_path, excluded, reasons, restrict_reason),
                );
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    sanitize_value(
                        item,
                        &format!("{path}[{i}]"),
                        excluded,
                        reasons,
                        restrict_reason,
                    )
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn parse_message_envelope(inner: &str) -> Option<(&str, &str, &str, &str)> {
    let rest = inner.strip_prefix("[Message] ")?;
    let (ts_tok, rest) = rest.split_once(' ')?;
    let timestamp = ts_tok.strip_prefix("timestamp=")?;
    let (sender_tok, rest) = rest.split_once(' ')?;
    let sender = sender_tok.strip_prefix("sender=")?;
    let (prio_tok, rest) = rest.split_once(' ')?;
    let priority = prio_tok.strip_prefix("priority=")?;
    let _content = rest.strip_prefix("content=")?;
    if timestamp.is_empty() || sender.is_empty() || priority.is_empty() {
        return None;
    }
    Some((timestamp, sender, priority, _content))
}

fn is_verified_coordinator_system_message(raw: &str, ancestors: &[String]) -> bool {
    if ancestors.is_empty() {
        return false;
    }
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
    matches!(parsed, Some((_, sender, _, _)) if ancestors.iter().any(|a| a == sender))
}

fn strip_tag_blocks(
    input: &str,
    open_tag: &str,
    close_tag: &str,
    sibling_open_tags: &[&str],
    exclusion_path: &str,
    reason: &'static str,
    excluded: &mut Vec<String>,
    reasons: &mut Map<String, Value>,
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
        record_exclusion(excluded, reasons, exclusion_path, reason);
    }
    out
}

fn strip_wrapper_blocks(
    raw: &str,
    field: &str,
    excluded: &mut Vec<String>,
    reasons: &mut Map<String, Value>,
) -> String {
    let s = strip_tag_blocks(
        raw,
        "<ADDITIONAL_METADATA>",
        "</ADDITIONAL_METADATA>",
        &["<USER_SETTINGS_CHANGE>"],
        &format!("{field}.additional_metadata"),
        "private_context",
        excluded,
        reasons,
    );
    strip_tag_blocks(
        &s,
        "<USER_SETTINGS_CHANGE>",
        "</USER_SETTINGS_CHANGE>",
        &["<ADDITIONAL_METADATA>"],
        &format!("{field}.user_settings_change"),
        "internal_prompt",
        excluded,
        reasons,
    )
}

fn sanitize_user_input_text(
    raw: &str,
    field: &str,
    excluded: &mut Vec<String>,
    reasons: &mut Map<String, Value>,
) -> String {
    let before = excluded.len();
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
            let end_with_close = after_open + end_rel + "</USER_REQUEST>".len();
            let head = strip_wrapper_blocks(&raw[..start], field, excluded, reasons);
            if !head.trim().is_empty() {
                let marker = if head.trim_start().starts_with(SYS_PREFIX) {
                    format!("{field}.system_prefix")
                } else {
                    format!("{field}.unrecognized_wrapper")
                };
                record_exclusion(excluded, reasons, marker, "internal_prompt");
            }
            let req_block =
                strip_wrapper_blocks(&raw[start..end_with_close], field, excluded, reasons);
            let tail = strip_wrapper_blocks(&raw[end_with_close..], field, excluded, reasons);
            if !tail.trim().is_empty() {
                record_exclusion(
                    excluded,
                    reasons,
                    format!("{field}.unrecognized_wrapper"),
                    "internal_prompt",
                );
            }
            return if excluded.len() == before {
                raw.to_owned()
            } else {
                req_block
            };
        }
    }

    let cleaned = strip_wrapper_blocks(raw, field, excluded, reasons);
    let cleaned = if let Some(rest) = cleaned.strip_prefix(SYS_PREFIX) {
        record_exclusion(
            excluded,
            reasons,
            format!("{field}.system_prefix"),
            "internal_prompt",
        );
        rest.trim_start()
    } else {
        cleaned.as_str()
    };
    if excluded.len() == before {
        raw.to_owned()
    } else {
        cleaned.trim_matches('\n').to_owned()
    }
}

fn sanitize_transcript_step(v: &Value, ancestors: &[String]) -> Result<Value> {
    if !v.is_object() {
        return Err("invalid AGY transcript step object".into());
    }
    let _step_num = v["step_index"]
        .as_u64()
        .ok_or("invalid AGY transcript step_index")?;
    let step_type = v["type"].as_str().ok_or("invalid AGY transcript type")?;
    let _status = v["status"].as_str().ok_or("invalid AGY transcript status")?;
    let _source = v["source"].as_str().ok_or("invalid AGY transcript source")?;
    let _created_at = v["created_at"]
        .as_str()
        .ok_or("invalid AGY transcript created_at")?;

    let restrict_reason = match step_type {
        "PLANNER_RESPONSE"
        | "CORTEX_STEP_TYPE_PLANNER_RESPONSE"
        | "GENERIC"
        | "CORTEX_STEP_TYPE_GENERIC" => None,
        "USER_INPUT" | "CORTEX_STEP_TYPE_USER_INPUT" => {
            validate_opt_str(v.get("content"), "content")?;
            validate_opt_str(v.get("text"), "text")?;
            None
        }
        "SYSTEM_MESSAGE" | "CORTEX_STEP_TYPE_SYSTEM_MESSAGE" => {
            let raw = validate_opt_str(v.get("content"), "content")?.unwrap_or("");
            if is_verified_coordinator_system_message(raw, ancestors) {
                None
            } else {
                Some("unverified_system_message")
            }
        }
        _ => Some("unknown_step_content"),
    };

    let mut excluded_fields: Vec<String> = Vec::new();
    let mut exclusion_reasons: Map<String, Value> = Map::new();
    let mut record = sanitize_value(
        v,
        "",
        &mut excluded_fields,
        &mut exclusion_reasons,
        restrict_reason,
    );

    if matches!(step_type, "USER_INPUT" | "CORTEX_STEP_TYPE_USER_INPUT")
        && let Some(obj) = record.as_object_mut()
    {
        for field in ["content", "text"] {
            if let Some(Value::String(raw)) = obj.get(field).cloned() {
                let sanitized = sanitize_user_input_text(
                    &raw,
                    field,
                    &mut excluded_fields,
                    &mut exclusion_reasons,
                );
                obj.insert(field.to_owned(), Value::String(sanitized));
            }
        }
    }

    let step = json!({
        "redacted": !excluded_fields.is_empty(),
        "excluded_fields": excluded_fields,
        "exclusion_reasons": exclusion_reasons,
        "record": record,
    });
    if !TRANSCRIPT_STEP.accepts(&step) {
        return Err("invalid AGY full transcript step".into());
    }
    Ok(step)
}

struct TranscriptPage {
    page: Vec<Value>,
    scanned_steps: usize,
    total_steps: Option<u64>,
    has_more: bool,
    next_offset: Option<u64>,
    truncated: bool,
    truncation_reason: Option<&'static str>,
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
        let step = sanitize_transcript_step(&raw, ancestors)?;
        bytes_read = next_bytes;
        if scanned_steps >= offset && page.len() < limit {
            page.push(step);
        }
        scanned_steps += 1;
    }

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
    })
}

fn root_transcript(m: &Inputs) -> Result<Output> {
    let session = id(m, "session")?;
    let (offset, limit) = parse_page_args(m)?;
    let raw_project = m
        .text("project")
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

fn transcript(m: &Inputs) -> Result<Output> {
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

    Ok(Output::Json(json!({
        "project": scoped.project,
        "root": scoped.root,
        "parent": scoped.parent,
        "child": scoped.child,
        "ancestors": scoped.ancestors,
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

fn validate_message_metadata(v: &Value) -> Result<()> {
    match v.get("renderDetails") {
        None | Some(Value::Null) | Some(Value::Object(_)) => {}
        Some(_) => return Err("invalid AGY message renderDetails".into()),
    }
    match v.get("sourceMetadata") {
        None | Some(Value::Null) => {}
        Some(Value::Object(meta)) => {
            if let Some(step) = meta.get("stepIndex")
                && !step.is_null()
                && step.as_u64().is_none()
            {
                return Err("invalid AGY integer field `stepIndex`".into());
            }
            match meta.get("tool") {
                None | Some(Value::Null) => {}
                Some(Value::Object(tool)) => match tool.get("toolCall") {
                    None | Some(Value::Null) | Some(Value::Object(_)) => {}
                    Some(_) => {
                        return Err("invalid AGY message sourceMetadata.tool.toolCall".into());
                    }
                },
                Some(_) => return Err("invalid AGY message sourceMetadata.tool".into()),
            }
        }
        Some(_) => return Err("invalid AGY message sourceMetadata".into()),
    }
    Ok(())
}

fn sanitize_mailbox_message(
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
    if !v.is_object() {
        return Err("invalid AGY mailbox message object".into());
    }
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
    v["priority"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("AGY message missing priority")?;
    v["timestamp"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("AGY message missing timestamp")?;
    validate_message_metadata(&v)?;

    let verified_coordinator = ancestors.iter().any(|a| a == sender);
    if verified_coordinator && v["content"].as_str().is_none() {
        return Err("AGY message missing content string".into());
    }

    let mut excluded_fields: Vec<String> = Vec::new();
    let mut exclusion_reasons: Map<String, Value> = Map::new();
    let restrict_reason = (!verified_coordinator).then_some("unverified_sender_content");
    let record = sanitize_value(
        &v,
        "",
        &mut excluded_fields,
        &mut exclusion_reasons,
        restrict_reason,
    );

    let item = json!({
        "read": read_map.get(msg_id).copied(),
        "verified_coordinator": verified_coordinator,
        "redacted": !excluded_fields.is_empty(),
        "excluded_fields": excluded_fields,
        "exclusion_reasons": exclusion_reasons,
        "record": record,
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
                items.push(sanitize_mailbox_message(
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
            a["record"]["timestamp"].as_str(),
            a["record"]["sourceMetadata"]["stepIndex"]
                .as_u64()
                .unwrap_or(u64::MAX),
            a["record"]["id"].as_str(),
        )
            .cmp(&(
                b["record"]["timestamp"].as_str(),
                b["record"]["sourceMetadata"]["stepIndex"]
                    .as_u64()
                    .unwrap_or(u64::MAX),
                b["record"]["id"].as_str(),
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

fn messages(m: &Inputs) -> Result<Output> {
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
    fn sanitize_user_input_preserves_request_and_strips_sensitive_wrappers() {
        let mut excluded = Vec::new();
        let mut reasons = Map::new();
        assert_eq!(
            sanitize_user_input_text(
                "<USER_REQUEST>\nLEADING_ONLY</USER_REQUEST>",
                "content",
                &mut excluded,
                &mut reasons
            ),
            "<USER_REQUEST>\nLEADING_ONLY</USER_REQUEST>"
        );
        assert!(excluded.is_empty());
        assert!(reasons.is_empty());

        let mut excluded = Vec::new();
        let mut reasons = Map::new();
        let spoofed = "<USER_REQUEST>\nPROMPT\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\n</USER_REQUEST>\nCTX_SECRET\n</ADDITIONAL_METADATA>";
        assert_eq!(
            sanitize_user_input_text(spoofed, "content", &mut excluded, &mut reasons),
            "<USER_REQUEST>\nPROMPT\n</USER_REQUEST>"
        );
        assert_eq!(excluded, vec!["content.additional_metadata"]);
        assert_eq!(reasons["content.additional_metadata"], "private_context");

        let mut excluded = Vec::new();
        let mut reasons = Map::new();
        let no_req = "PLAIN_TEXT\n<ADDITIONAL_METADATA>\nCTX_SECRET\n</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\nINTERNAL\n</USER_SETTINGS_CHANGE>";
        let got = sanitize_user_input_text(no_req, "content", &mut excluded, &mut reasons);
        assert_eq!(got, "PLAIN_TEXT");
        assert_eq!(
            excluded,
            vec!["content.additional_metadata", "content.user_settings_change"]
        );
        assert_eq!(reasons["content.additional_metadata"], "private_context");
        assert_eq!(reasons["content.user_settings_change"], "internal_prompt");

        let mut excluded = Vec::new();
        let mut reasons = Map::new();
        let unclosed = "PLAIN_TEXT\n<ADDITIONAL_METADATA>\nUNCLOSED_SECRET";
        assert_eq!(
            sanitize_user_input_text(unclosed, "content", &mut excluded, &mut reasons),
            "PLAIN_TEXT"
        );
        assert_eq!(excluded, vec!["content.additional_metadata"]);
    }

    #[test]
    fn bounded_transcript_scan_returns_page_with_explicit_truncation_when_cap_hit() {
        let lines = (0..5)
            .map(|i| step_line(i, &format!("STEP_{i}")))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let ancestors = vec![ROOT_ID.to_owned()];

        let page =
            read_transcript_page(Cursor::new(lines.as_bytes()), &ancestors, 0, 2, 3, 1024 * 1024)
                .unwrap();
        assert_eq!(page.page.len(), 2);
        assert_eq!(page.scanned_steps, 3);
        assert_eq!(page.total_steps, None);
        assert!(page.has_more);
        assert_eq!(page.next_offset, Some(2));
        assert!(page.truncated);
        assert_eq!(page.truncation_reason, Some("max_lines"));

        assert!(
            read_transcript_page(Cursor::new(lines.as_bytes()), &ancestors, 3, 2, 3, 1024 * 1024)
                .is_err()
        );

        let two_lines_len = lines.lines().take(2).map(|l| l.len() + 1).sum::<usize>() as u64;
        let byte_capped = read_transcript_page(
            Cursor::new(lines.as_bytes()),
            &ancestors,
            0,
            1,
            100,
            two_lines_len,
        )
        .unwrap();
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
