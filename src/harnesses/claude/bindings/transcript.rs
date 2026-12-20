use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_META_BYTES: u64 = 64 * 1024;
const MAX_LINES: usize = 50_000;
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_MESSAGES_LIMIT: usize = 500;
const MAX_MESSAGES_LIMIT: usize = 2000;
const MAX_EXCLUDED_ITEMS: usize = 2000;

const LINEAGE_MESSAGE_SHAPE: Shape = Shape::Object(&[
    ("uuid", Shape::String),
    ("parent_uuid", Shape::Nullable(&Shape::String)),
]);

const LINEAGE_BRANCH_SHAPE: Shape = Shape::Object(&[
    ("parent_uuid", Shape::Nullable(&Shape::String)),
    ("children", Shape::Array(&Shape::String)),
]);

const LINEAGE_SHAPE: Shape = Shape::Object(&[
    ("messages", Shape::Array(&LINEAGE_MESSAGE_SHAPE)),
    ("branches", Shape::Array(&LINEAGE_BRANCH_SHAPE)),
]);

const TURN_SETTING_ENTRY_SHAPE: Shape = Shape::Object(&[
    ("uuid", Shape::Nullable(&Shape::String)),
    ("kind", Shape::String),
    ("model", Shape::Nullable(&Shape::String)),
    ("effort", Shape::Nullable(&Shape::String)),
    ("permission_mode", Shape::Nullable(&Shape::String)),
    ("system_prompt_present", Shape::Boolean),
]);

const TURN_SETTINGS_SHAPE: Shape =
    Shape::Object(&[("entries", Shape::Array(&TURN_SETTING_ENTRY_SHAPE))]);

const ORIGIN_ENTRY_SHAPE: Shape = Shape::Object(&[
    ("uuid", Shape::Nullable(&Shape::String)),
    ("parent_uuid", Shape::Nullable(&Shape::String)),
    ("origin_kind", Shape::String),
    ("origin", Shape::Any),
    ("body_omitted", Shape::Boolean),
]);

const ORIGIN_SHAPE: Shape = Shape::Object(&[("entries", Shape::Array(&ORIGIN_ENTRY_SHAPE))]);

const TRANSCRIPT_EXCLUDED_SHAPE: Shape = Shape::Object(&[
    ("line", Shape::Integer),
    ("type", Shape::String),
    ("uuid", Shape::Nullable(&Shape::String)),
    ("parent_uuid", Shape::Nullable(&Shape::String)),
    ("reason", Shape::String),
]);

const TRANSCRIPT_RECORD_SHAPE: Shape = Shape::Object(&[
    ("line", Shape::Integer),
    ("type", Shape::String),
    ("subtype", Shape::Nullable(&Shape::String)),
    ("uuid", Shape::Nullable(&Shape::String)),
    ("parent_uuid", Shape::Nullable(&Shape::String)),
    ("session_id", Shape::Nullable(&Shape::String)),
    ("timestamp", Shape::Nullable(&Shape::String)),
    ("agent_id", Shape::Nullable(&Shape::String)),
    ("is_sidechain", Shape::Nullable(&Shape::Boolean)),
    ("is_meta", Shape::Nullable(&Shape::Boolean)),
    ("origin", Shape::Any),
    ("message", Shape::Any),
    ("extra", Shape::Any),
    ("redacted", Shape::Boolean),
    ("omitted_fields", Shape::Array(&Shape::String)),
]);

const SESSION_MESSAGES_SHAPE: Shape = Shape::Object(&[
    ("session_id", Shape::String),
    ("agent_id", Shape::Nullable(&Shape::String)),
    ("scope", Shape::String),
    ("total_lines", Shape::Integer),
    ("total_records", Shape::Integer),
    ("offset", Shape::Integer),
    ("limit", Shape::Integer),
    ("max_limit", Shape::Integer),
    ("next_offset", Shape::Nullable(&Shape::Integer)),
    ("truncated", Shape::Boolean),
    ("truncation_reason", Shape::Nullable(&Shape::String)),
    ("type_filter", Shape::Nullable(&Shape::Array(&Shape::String))),
    ("branches", Shape::Array(&LINEAGE_BRANCH_SHAPE)),
    ("total_excluded", Shape::Integer),
    ("excluded_truncated", Shape::Boolean),
    ("excluded", Shape::Array(&TRANSCRIPT_EXCLUDED_SHAPE)),
    ("records", Shape::Array(&TRANSCRIPT_RECORD_SHAPE)),
]);

const SUBAGENT_METADATA_ENTRY_SHAPE: Shape = Shape::Object(&[
    ("agent_id", Shape::String),
    ("agent_type", Shape::Nullable(&Shape::String)),
    ("is_built_in", Shape::Nullable(&Shape::Boolean)),
    ("tool_use_id", Shape::Nullable(&Shape::String)),
    ("parent_agent_id", Shape::Nullable(&Shape::String)),
    ("spawn_depth", Shape::Nullable(&Shape::Integer)),
    ("request_shape", Shape::Nullable(&Shape::String)),
    ("request_non_interactive", Shape::Nullable(&Shape::Boolean)),
    ("model", Shape::Nullable(&Shape::String)),
    ("picked_effort_model", Shape::Nullable(&Shape::String)),
    ("finished", Shape::Nullable(&Shape::Boolean)),
    ("stopped_by_user", Shape::Nullable(&Shape::Boolean)),
]);

const SUBAGENT_METADATA_SHAPE: Shape = Shape::Object(&[
    ("session_id", Shape::String),
    ("subagents", Shape::Array(&SUBAGENT_METADATA_ENTRY_SHAPE)),
]);

pub const MESSAGE_LINEAGE: Binding = Binding::new(
    "session.message.lineage",
    "--file PATH  Read recorded message ancestry, including siblings sharing a parent",
    "<CLAUDE_CONFIG_DIR>/projects/<project>/<session-id>.jsonl · uuid, parentUuid",
    &Implementation {
        id: "session-transcript",
        mechanism: crate::core::Mechanism::Filesystem,
        custom: false,
        target: Target::Global(handle_lineage),
    },
)
.derived()
.bind(Contract::read(
    "transcript message lineage",
    || vec![option("file", "PATH").required(true)],
    LINEAGE_SHAPE,
));

pub const TURN_SETTINGS: Binding = Binding::new(
    "session.turn.settings",
    "--file PATH  Read historical settings recorded in a session transcript where present",
    "<CLAUDE_CONFIG_DIR>/projects/<project>/<session-id>.jsonl · assistant.message.model, assistant.effort, permission-mode.permissionMode, attachment.systemPrompt",
    &Implementation {
        id: "session-transcript",
        mechanism: crate::core::Mechanism::Filesystem,
        custom: false,
        target: Target::Global(handle_turn_settings),
    },
)
.derived()
.bind(Contract::read(
    "transcript turn settings",
    || vec![option("file", "PATH").required(true)],
    TURN_SETTINGS_SHAPE,
));

pub const MESSAGE_ORIGIN: Binding = Binding::new(
    "session.message.origin",
    "--file PATH  Read recorded message provenance, including peer and coordinator delivery",
    "<CLAUDE_CONFIG_DIR>/projects/<project>/<session-id>.jsonl · origin",
    &Implementation {
        id: "session-transcript",
        mechanism: crate::core::Mechanism::Filesystem,
        custom: false,
        target: Target::Global(handle_origin),
    },
)
.bind(Contract::read(
    "transcript message origin",
    || vec![option("file", "PATH").required(true)],
    ORIGIN_SHAPE,
));

pub const SESSION_MESSAGES: Binding = Binding::new(
    "session.messages",
    "--project DIR [--agent AGENT_ID] [--limit COUNT] [--offset COUNT] [--type TYPE]... SESSION_ID  Read persisted root or subagent transcript records in chronological order",
    "<CLAUDE_CONFIG_DIR>/projects/<project>/<session-id>.jsonl · <session-id>/subagents/agent-<agent-id>.jsonl",
    &Implementation {
        id: "session-transcript",
        mechanism: crate::core::Mechanism::Filesystem,
        custom: false,
        target: Target::Global(handle_session_messages),
    },
)
.bind(Contract::read(
    "transcript session messages",
    || {
        vec![
            option("project", "DIR").required(true),
            option("agent", "AGENT_ID"),
            option("limit", "COUNT"),
            option("offset", "COUNT"),
            option("type", "RECORD_TYPE").action(clap::ArgAction::Append),
            positional("SESSION_ID"),
        ]
    },
    SESSION_MESSAGES_SHAPE,
));

pub const SUBAGENT_METADATA: Binding = Binding::new(
    "session.subagent.metadata",
    "--project DIR [--agent AGENT_ID] SESSION_ID  Read persisted subagent metadata (parentage, depth, model, completion) scoped to a project and session",
    "<CLAUDE_CONFIG_DIR>/projects/<project>/<session-id>/subagents/agent-<agent-id>.meta.json",
    &Implementation {
        id: "session-transcript",
        mechanism: crate::core::Mechanism::Filesystem,
        custom: false,
        target: Target::Global(handle_subagent_metadata),
    },
)
.bind(Contract::read(
    "transcript subagent metadata",
    || {
        vec![
            option("project", "DIR").required(true),
            option("agent", "AGENT_ID"),
            positional("SESSION_ID"),
        ]
    },
    SUBAGENT_METADATA_SHAPE,
));

pub const BINDINGS: &[Binding] = &[
    MESSAGE_LINEAGE,
    TURN_SETTINGS,
    MESSAGE_ORIGIN,
    SESSION_MESSAGES,
    SUBAGENT_METADATA,
];

fn parse_file_arg(args: &[String]) -> Result<String> {
    let mut file: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(val) = arg.strip_prefix("--file=") {
            if file.is_some() {
                return Err("duplicate --file option".into());
            }
            if val.is_empty() {
                return Err("empty --file path".into());
            }
            file = Some(val.to_owned());
            i += 1;
        } else if arg == "--file" {
            if file.is_some() {
                return Err("duplicate --file option".into());
            }
            let val = args.get(i + 1).ok_or("missing value for --file")?;
            if val.is_empty() {
                return Err("empty --file path".into());
            }
            file = Some(val.to_owned());
            i += 2;
        } else {
            return Err(format!("unexpected argument: {arg}").into());
        }
    }
    file.ok_or_else(|| "missing required --file PATH".into())
}

fn open_regular_nofollow(
    path: &Path,
    expected_uid: Option<u32>,
    missing_err: &str,
    max_bytes: Option<u64>,
) -> Result<(File, u64)> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(missing_err.into()),
        Err(_) => return Err("cannot inspect transcript file".into()),
    };
    if meta.file_type().is_symlink() {
        return Err("refusing symlinked transcript file".into());
    }
    if !meta.file_type().is_file() {
        return Err("transcript path is not a regular file".into());
    }
    if let Some(uid) = expected_uid
        && meta.uid() != uid
    {
        return Err("transcript file must be owned by current user".into());
    }
    if let Some(limit) = max_bytes
        && meta.len() > limit
    {
        return Err("transcript file exceeded size limit".into());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| "failed to open transcript file")?;
    let fmeta = file
        .metadata()
        .map_err(|_| "cannot inspect opened transcript file")?;
    if !fmeta.file_type().is_file() {
        return Err("transcript path is not a regular file".into());
    }
    if let Some(uid) = expected_uid
        && fmeta.uid() != uid
    {
        return Err("transcript file must be owned by current user".into());
    }
    if let Some(limit) = max_bytes
        && fmeta.len() > limit
    {
        return Err("transcript file exceeded size limit".into());
    }
    Ok((file, fmeta.len()))
}

fn stream_jsonl_lines<F>(
    path: &Path,
    expected_uid: Option<u32>,
    missing_err: &str,
    mut on_record: F,
) -> Result<usize>
where
    F: FnMut(usize, &serde_json::Map<String, Value>) -> Result<()>,
{
    let (file, file_len) =
        open_regular_nofollow(path, expected_uid, missing_err, Some(MAX_FILE_BYTES))?;
    let mut reader = BufReader::new(file.take(file_len));
    let mut buf = Vec::new();
    let mut physical_line = 0usize;
    let mut non_empty_count = 0usize;

    loop {
        buf.clear();
        let bytes = reader
            .by_ref()
            .take(MAX_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut buf)
            .map_err(|_| "failed to read transcript line")?;
        if bytes == 0 {
            break;
        }
        if buf.len() > MAX_LINE_BYTES {
            return Err("transcript line exceeded size limit".into());
        }
        physical_line += 1;
        let line = std::str::from_utf8(&buf)
            .map_err(|_| "transcript contains invalid UTF-8")?
            .trim();
        if line.is_empty() {
            continue;
        }
        non_empty_count += 1;
        if non_empty_count > MAX_LINES {
            return Err("transcript exceeded line count limit".into());
        }
        let val: Value =
            serde_json::from_str(line).map_err(|_| "transcript contains invalid JSON")?;
        let obj = val
            .as_object()
            .ok_or("transcript line is not a JSON object")?;
        on_record(physical_line, obj)?;
    }
    Ok(non_empty_count)
}

fn stream_jsonl<F>(path: &Path, mut on_record: F) -> Result<()>
where
    F: FnMut(&serde_json::Map<String, Value>) -> Result<()>,
{
    stream_jsonl_lines(path, None, "failed to stat transcript file", |_, obj| {
        on_record(obj)
    })
    .map(|_| ())
}

fn handle_lineage(args: &[String]) -> Result<Output> {
    let path = parse_file_arg(args)?;
    let mut messages = Vec::new();
    let mut children_by_parent: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();

    stream_jsonl(Path::new(&path), |obj| {
        let Some(uuid) = obj.get("uuid").and_then(Value::as_str) else {
            return Ok(());
        };
        let parent_uuid = obj
            .get("parentUuid")
            .and_then(Value::as_str)
            .map(str::to_owned);
        children_by_parent
            .entry(parent_uuid.clone())
            .or_default()
            .push(uuid.to_owned());
        messages.push(json!({
            "uuid": uuid,
            "parent_uuid": parent_uuid,
        }));
        Ok(())
    })?;

    let branches: Vec<Value> = children_by_parent
        .into_iter()
        .filter(|(_, children)| children.len() > 1)
        .map(|(parent_uuid, children)| {
            json!({
                "parent_uuid": parent_uuid,
                "children": children,
            })
        })
        .collect();

    Ok(Output::Json(json!({
        "messages": messages,
        "branches": branches,
    })))
}

fn handle_turn_settings(args: &[String]) -> Result<Output> {
    let path = parse_file_arg(args)?;
    let mut entries = Vec::new();

    stream_jsonl(Path::new(&path), |obj| {
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
        let uuid = obj.get("uuid").and_then(Value::as_str);

        match kind {
            "assistant" => {
                let model = obj
                    .get("message")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get("model"))
                    .and_then(Value::as_str);
                let effort = obj.get("effort").and_then(Value::as_str);
                if model.is_some() || effort.is_some() {
                    entries.push(json!({
                        "uuid": uuid,
                        "kind": "assistant",
                        "model": model,
                        "effort": effort,
                        "permission_mode": Value::Null,
                        "system_prompt_present": false,
                    }));
                }
            }
            "permission-mode" => {
                if let Some(mode) = obj.get("permissionMode").and_then(Value::as_str) {
                    entries.push(json!({
                        "uuid": uuid,
                        "kind": "permission-mode",
                        "model": Value::Null,
                        "effort": Value::Null,
                        "permission_mode": mode,
                        "system_prompt_present": false,
                    }));
                }
            }
            "attachment" => {
                let has_system_prompt = obj.get("systemPrompt").is_some_and(|v| !v.is_null())
                    || obj
                        .get("attachment")
                        .and_then(Value::as_object)
                        .is_some_and(|a| {
                            a.get("systemPrompt").is_some_and(|v| !v.is_null())
                                || a.get("type").and_then(Value::as_str) == Some("systemPrompt")
                        });
                if has_system_prompt {
                    entries.push(json!({
                        "uuid": uuid,
                        "kind": "attachment",
                        "model": Value::Null,
                        "effort": Value::Null,
                        "permission_mode": Value::Null,
                        "system_prompt_present": true,
                    }));
                }
            }
            _ => {}
        }
        Ok(())
    })?;

    Ok(Output::Json(json!({ "entries": entries })))
}

fn sanitize_origin(
    origin_val: Option<&Value>,
    omitted: &mut Vec<String>,
    prefix: &str,
) -> (Value, bool) {
    let Some(obj) = origin_val.and_then(Value::as_object) else {
        return (Value::Null, false);
    };
    let mut out = serde_json::Map::new();
    let mut body_omitted = false;
    for (k, v) in obj {
        let child_path = format!("{prefix}.{k}");
        if k == "body" {
            body_omitted = true;
            omitted.push(child_path);
            continue;
        }
        if is_sensitive_key(k) {
            omitted.push(child_path);
            continue;
        }
        out.insert(k.clone(), sanitize_value(v, &child_path, omitted));
    }
    (Value::Object(out), body_omitted)
}

fn handle_origin(args: &[String]) -> Result<Output> {
    let path = parse_file_arg(args)?;
    let mut entries = Vec::new();

    stream_jsonl(Path::new(&path), |obj| {
        let Some(origin_val) = obj.get("origin") else {
            return Ok(());
        };
        let Some(origin_kind) = origin_val
            .as_object()
            .and_then(|o| o.get("kind"))
            .and_then(Value::as_str)
        else {
            return Ok(());
        };
        let uuid = obj.get("uuid").and_then(Value::as_str);
        let parent_uuid = obj.get("parentUuid").and_then(Value::as_str);
        let mut omitted = Vec::new();
        let (sanitized_origin, body_omitted) = sanitize_origin(Some(origin_val), &mut omitted, "origin");
        entries.push(json!({
            "uuid": uuid,
            "parent_uuid": parent_uuid,
            "origin_kind": origin_kind,
            "origin": sanitized_origin,
            "body_omitted": body_omitted,
        }));
        Ok(())
    })?;

    Ok(Output::Json(json!({ "entries": entries })))
}

fn current_uid() -> u32 {
    // SAFETY: geteuid has no arguments or preconditions.
    unsafe { libc::geteuid() }
}

fn valid_agent_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && !id.contains("..")
        && id.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn resolve_config_dir() -> Result<PathBuf> {
    if let Ok(config_dir) = std::env::var("CLAUDE_CONFIG_DIR")
        && !config_dir.trim().is_empty()
    {
        if config_dir.chars().any(char::is_control) {
            return Err("invalid CLAUDE_CONFIG_DIR".into());
        }
        return Ok(PathBuf::from(config_dir));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        if home.chars().any(char::is_control) {
            return Err("invalid HOME".into());
        }
        return Ok(PathBuf::from(home).join(".claude"));
    }
    Err("neither CLAUDE_CONFIG_DIR nor HOME is set".into())
}

fn validate_project_dir(raw: &str) -> Result<PathBuf> {
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err("invalid --project directory".into());
    }
    let canonical = Path::new(raw)
        .canonicalize()
        .map_err(|_| "project directory does not exist")?;
    if !canonical.is_dir() {
        return Err("project path is not a directory".into());
    }
    Ok(canonical)
}

fn to_base36(mut n: u64) -> String {
    if n == 0 {
        return "0".to_owned();
    }
    let mut digits = Vec::new();
    while n > 0 {
        let rem = (n % 36) as u8;
        digits.push(if rem < 10 { b'0' + rem } else { b'a' + (rem - 10) });
        n /= 36;
    }
    digits.reverse();
    String::from_utf8(digits).unwrap()
}

fn encode_project_dir(canonical_project: &str) -> String {
    const MAX_LEN: usize = 200;
    let units: Vec<u16> = canonical_project.encode_utf16().collect();
    let mut sanitized = String::with_capacity(units.len());
    for &u in &units {
        if let Some(ch) = u8::try_from(u).ok().map(char::from)
            && ch.is_ascii_alphanumeric()
        {
            sanitized.push(ch);
        } else {
            sanitized.push('-');
        }
    }
    if units.len() <= MAX_LEN {
        return sanitized;
    }
    // Match Claude Code's `la(e)` hash suffix when encoded project key exceeds 200 units.
    let mut hash: i32 = 0;
    for &u in &units {
        hash = hash.wrapping_shl(5).wrapping_sub(hash).wrapping_add(u as i32);
    }
    format!(
        "{}-{}",
        &sanitized[..MAX_LEN],
        to_base36(i64::from(hash).unsigned_abs())
    )
}

fn ensure_owned_dir(path: &Path, expected_uid: u32, missing_err: &str) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(missing_err.into()),
        Err(_) => return Err("cannot inspect transcript directory".into()),
    };
    if meta.file_type().is_symlink() {
        return Err("refusing symlinked transcript directory".into());
    }
    if !meta.is_dir() {
        return Err("expected directory in transcript store".into());
    }
    if meta.uid() != expected_uid {
        return Err("transcript directory must be owned by current user".into());
    }
    Ok(())
}

fn resolve_session_store(project_raw: &str, session_id: &str) -> Result<(u32, PathBuf, PathBuf)> {
    let project = validate_project_dir(project_raw)?;
    let project_str = project.to_str().ok_or("expected UTF-8 project path")?;
    if !super::launch::uuid(session_id) {
        return Err("expected session UUID".into());
    }
    let uid = current_uid();
    let config_dir = resolve_config_dir()?;
    ensure_owned_dir(&config_dir, uid, "no matching persisted session")?;
    let projects_dir = config_dir.join("projects");
    ensure_owned_dir(&projects_dir, uid, "no matching persisted session")?;
    let project_store = projects_dir.join(encode_project_dir(project_str));
    ensure_owned_dir(&project_store, uid, "no matching persisted session")?;
    let parent_transcript = project_store.join(format!("{session_id}.jsonl"));
    open_regular_nofollow(
        &parent_transcript,
        Some(uid),
        "no matching persisted session",
        None,
    )?;
    Ok((uid, project_store, parent_transcript))
}

fn optional_safe_string(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    allow_spaces: bool,
) -> Result<Option<String>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.is_empty()
                || s.len() > 128
                || s.trim() != s
                || s.chars().any(char::is_control)
                || (!allow_spaces && s.chars().any(char::is_whitespace))
            {
                return Err(format!("invalid {key} in subagent metadata").into());
            }
            Ok(Some(s.clone()))
        }
        Some(_) => Err(format!("invalid {key} type in subagent metadata").into()),
    }
}

fn optional_bool(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<bool>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("invalid {key} type in subagent metadata").into()),
    }
}

fn optional_nonneg_int(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<u64>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = v
                .as_u64()
                .ok_or_else(|| format!("invalid {key} in subagent metadata"))?;
            Ok(Some(n))
        }
    }
}

fn read_subagent_meta(path: &Path, agent_id: &str, expected_uid: u32) -> Result<Value> {
    let (file, _) = open_regular_nofollow(
        path,
        Some(expected_uid),
        "no matching persisted subagent metadata",
        Some(MAX_META_BYTES),
    )?;
    let mut raw = Vec::new();
    file.take(MAX_META_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "failed to read subagent metadata file")?;
    if raw.len() as u64 > MAX_META_BYTES {
        return Err("subagent metadata file exceeded size limit".into());
    }
    let parsed: Value =
        serde_json::from_slice(&raw).map_err(|_| "subagent metadata contains invalid JSON")?;
    let obj = parsed
        .as_object()
        .ok_or("subagent metadata is not a JSON object")?;

    let agent_type = optional_safe_string(obj, "agentType", true)?;
    let is_built_in = optional_bool(obj, "isBuiltIn")?;
    let tool_use_id = optional_safe_string(obj, "toolUseId", false)?;
    let parent_agent_id = match obj.get("parentAgentId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if !valid_agent_id(s) || s == agent_id {
                return Err("invalid parentAgentId in subagent metadata".into());
            }
            Some(s.clone())
        }
        Some(_) => return Err("invalid parentAgentId type in subagent metadata".into()),
    };
    let spawn_depth = optional_nonneg_int(obj, "spawnDepth")?;
    let request_shape = optional_safe_string(obj, "requestShape", false)?;
    let request_non_interactive = optional_bool(obj, "requestNonInteractive")?;
    let model = optional_safe_string(obj, "model", false)?;
    let picked_effort_model = optional_safe_string(obj, "pickedEffortModel", false)?;
    let finished = optional_bool(obj, "finished")?;
    let stopped_by_user = optional_bool(obj, "stoppedByUser")?;

    // Project strictly allowlisted fields; never expose description, prompt, or paths.
    Ok(json!({
        "agent_id": agent_id,
        "agent_type": agent_type,
        "is_built_in": is_built_in,
        "tool_use_id": tool_use_id,
        "parent_agent_id": parent_agent_id,
        "spawn_depth": spawn_depth,
        "request_shape": request_shape,
        "request_non_interactive": request_non_interactive,
        "model": model,
        "picked_effort_model": picked_effort_model,
        "finished": finished,
        "stopped_by_user": stopped_by_user,
    }))
}

fn handle_subagent_metadata(args: &[String]) -> Result<Output> {
    let matches = SUBAGENT_METADATA
        .contract
        .unwrap()
        .parser()
        .no_binary_name(true)
        .try_get_matches_from(args)?;
    let session_id = matches.get_one::<String>("SESSION_ID").unwrap();
    let agent_filter = matches.get_one::<String>("agent").map(String::as_str);
    if let Some(agent_id) = agent_filter
        && !valid_agent_id(agent_id)
    {
        return Err("expected subagent ID".into());
    }

    let (uid, project_store, _) =
        resolve_session_store(matches.get_one::<String>("project").unwrap(), session_id)?;

    let session_dir = project_store.join(session_id);
    match fs::symlink_metadata(&session_dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if agent_filter.is_some() {
                return Err("no matching persisted subagent metadata".into());
            }
            return Ok(Output::Json(json!({
                "session_id": session_id,
                "subagents": [],
            })));
        }
        _ => ensure_owned_dir(&session_dir, uid, "no matching persisted subagent metadata")?,
    }

    let subagents_dir = session_dir.join("subagents");
    match fs::symlink_metadata(&subagents_dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if agent_filter.is_some() {
                return Err("no matching persisted subagent metadata".into());
            }
            return Ok(Output::Json(json!({
                "session_id": session_id,
                "subagents": [],
            })));
        }
        _ => ensure_owned_dir(&subagents_dir, uid, "no matching persisted subagent metadata")?,
    }

    let mut subagents = Vec::new();
    if let Some(agent_id) = agent_filter {
        let meta_path = subagents_dir.join(format!("agent-{agent_id}.meta.json"));
        subagents.push(read_subagent_meta(&meta_path, agent_id, uid)?);
    } else {
        let entries =
            fs::read_dir(&subagents_dir).map_err(|_| "cannot read subagents directory")?;
        for entry in entries {
            let entry = entry.map_err(|_| "cannot read subagents directory entry")?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let Some(rest) = name.strip_prefix("agent-") else {
                continue;
            };
            let Some(agent_id) = rest.strip_suffix(".meta.json") else {
                continue;
            };
            if !valid_agent_id(agent_id) {
                return Err("invalid subagent metadata filename".into());
            }
            subagents.push(read_subagent_meta(&entry.path(), agent_id, uid)?);
        }
        subagents.sort_by(|a, b| a["agent_id"].as_str().cmp(&b["agent_id"].as_str()));
    }

    Ok(Output::Json(json!({
        "session_id": session_id,
        "subagents": subagents,
    })))
}

fn parse_messages_pagination(matches: &clap::ArgMatches) -> Result<(usize, usize)> {
    let limit = match matches.get_one::<String>("limit") {
        Some(raw) => {
            let n: usize = raw
                .parse()
                .map_err(|_| format!("expected integer between 1 and {MAX_MESSAGES_LIMIT} for --limit"))?;
            if n == 0 || n > MAX_MESSAGES_LIMIT {
                return Err(
                    format!("expected integer between 1 and {MAX_MESSAGES_LIMIT} for --limit")
                        .into(),
                );
            }
            n
        }
        None => DEFAULT_MESSAGES_LIMIT,
    };
    let offset = match matches.get_one::<String>("offset") {
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| "expected non-negative integer for --offset")?,
        None => 0,
    };
    Ok((limit, offset))
}

fn parse_type_filter(matches: &clap::ArgMatches) -> Result<Option<Vec<String>>> {
    let Some(values) = matches.get_many::<String>("type") else {
        return Ok(None);
    };
    let mut types = Vec::new();
    for raw in values {
        if raw.is_empty()
            || raw.len() > 64
            || raw.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err("invalid --type filter".into());
        }
        if !types.iter().any(|existing| existing == raw) {
            types.push(raw.clone());
        }
    }
    Ok(Some(types))
}

fn split_key_tokens(name: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for ch in name.chars() {
        if !ch.is_ascii_alphanumeric() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && prev_lower && !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
        current.push(ch.to_ascii_lowercase());
        prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn is_sensitive_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "thinking"
            | "signature"
            | "systemprompt"
            | "system_prompt"
            | "encryptedcontent"
            | "encrypted_content"
            | "x-api-key"
            | "x_api_key"
    ) {
        return true;
    }
    let tokens = split_key_tokens(name);
    if tokens.iter().any(|t| {
        matches!(
            t.as_str(),
            "secret"
                | "secrets"
                | "password"
                | "passwd"
                | "pwd"
                | "credential"
                | "credentials"
                | "authorization"
                | "bearer"
                | "jwt"
                | "cookie"
                | "cookies"
                | "apikey"
                | "accesstoken"
                | "refreshtoken"
                | "authtoken"
                | "privatekey"
                | "token"
        )
    }) {
        return true;
    }
    tokens.windows(2).any(|w| {
        matches!(
            (w[0].as_str(), w[1].as_str()),
            ("system", "prompt")
                | ("encrypted", "content")
                | ("api", "key")
                | ("secret", "key")
                | ("private", "key")
                | ("access", "key")
                | ("signing", "key")
                | ("encryption", "key")
                | ("set", "cookie")
                | ("auth", "header")
                | ("api", "secret")
                | ("client", "secret")
        )
    })
}

fn sanitize_value(val: &Value, path: &str, omitted: &mut Vec<String>) -> Value {
    match val {
        Value::Object(obj) => {
            if let Some(block_type) = obj.get("type").and_then(Value::as_str) {
                if block_type == "thinking" {
                    omitted.push(format!("{path}.thinking"));
                    if obj.contains_key("signature") {
                        omitted.push(format!("{path}.signature"));
                    }
                    return json!({ "type": "thinking", "redacted": true });
                }
                if block_type == "redacted_thinking" {
                    omitted.push(format!("{path}.data"));
                    if obj.contains_key("signature") {
                        omitted.push(format!("{path}.signature"));
                    }
                    return json!({ "type": "redacted_thinking", "redacted": true });
                }
            }
            let mut out = serde_json::Map::new();
            let mut had_redaction = false;
            for (k, v) in obj {
                let child_path = format!("{path}.{k}");
                if is_sensitive_key(k) {
                    omitted.push(child_path);
                    had_redaction = true;
                    continue;
                }
                out.insert(k.clone(), sanitize_value(v, &child_path, omitted));
            }
            if had_redaction && obj.contains_key("type") && !out.contains_key("redacted") {
                out.insert("redacted".into(), Value::Bool(true));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(idx, item)| sanitize_value(item, &format!("{path}[{idx}]"), omitted))
                .collect(),
        ),
        _ => val.clone(),
    }
}

fn sanitize_message_value(msg: Option<&Value>, omitted: &mut Vec<String>) -> Value {
    match msg {
        None => Value::Null,
        Some(val) => sanitize_value(val, "message", omitted),
    }
}

fn copy_sanitized_aliased_fields(
    src: &serde_json::Map<String, Value>,
    dst: &mut serde_json::Map<String, Value>,
    omitted: &mut Vec<String>,
    handled: &mut std::collections::BTreeSet<String>,
    fields: &[(&str, &str)],
) {
    for &(src_key, dst_key) in fields {
        if let Some(val) = src.get(src_key) {
            handled.insert(src_key.to_owned());
            if is_sensitive_key(src_key) {
                omitted.push(src_key.to_owned());
            } else {
                dst.insert(dst_key.to_owned(), sanitize_value(val, src_key, omitted));
            }
        }
    }
}

fn is_included_record_type(record_type: &str) -> bool {
    matches!(
        record_type,
        "user"
            | "assistant"
            | "system"
            | "attachment"
            | "permission-mode"
            | "queue-operation"
            | "progress"
            | "custom-title"
            | "agent-name"
            | "tag"
            | "mode"
    )
}

fn exclusion_reason(record_type: &str) -> &'static str {
    match record_type {
        "api-request-blob" => "privileged_request_blob",
        "api-request-shape" | "api-request" => "privileged_request_metadata",
        "last-prompt" => "duplicate_prompt_snapshot",
        "file-history-snapshot" => "internal_file_snapshot",
        "atis-latch" | "tools-used" | "cost-state" | "host-row" => "internal_runtime_record",
        _ => "unrecognized_internal_record",
    }
}

fn project_included_record(
    line_num: usize,
    record_type: &str,
    obj: &serde_json::Map<String, Value>,
) -> Value {
    let mut omitted = Vec::new();
    let mut handled = std::collections::BTreeSet::new();
    handled.insert("type".to_owned());

    let mut rec = serde_json::Map::new();
    rec.insert("line".into(), json!(line_num));
    rec.insert("type".into(), json!(record_type));

    let mut subtype = obj.get("subtype").and_then(Value::as_str);
    if matches!(obj.get("subtype"), None | Some(Value::Null) | Some(Value::String(_))) {
        if obj.contains_key("subtype") {
            handled.insert("subtype".to_owned());
        }
    }

    let uuid = obj.get("uuid").and_then(Value::as_str);
    if matches!(obj.get("uuid"), None | Some(Value::Null) | Some(Value::String(_))) && obj.contains_key("uuid") {
        handled.insert("uuid".to_owned());
    }
    let parent_uuid = obj.get("parentUuid").and_then(Value::as_str);
    if matches!(obj.get("parentUuid"), None | Some(Value::Null) | Some(Value::String(_))) && obj.contains_key("parentUuid") {
        handled.insert("parentUuid".to_owned());
    }
    let session_id = obj.get("sessionId").and_then(Value::as_str);
    if matches!(obj.get("sessionId"), None | Some(Value::Null) | Some(Value::String(_))) && obj.contains_key("sessionId") {
        handled.insert("sessionId".to_owned());
    }
    let timestamp = obj.get("timestamp").and_then(Value::as_str);
    if matches!(obj.get("timestamp"), None | Some(Value::Null) | Some(Value::String(_))) && obj.contains_key("timestamp") {
        handled.insert("timestamp".to_owned());
    }
    let agent_id = obj.get("agentId").and_then(Value::as_str);
    if matches!(obj.get("agentId"), None | Some(Value::Null) | Some(Value::String(_))) && obj.contains_key("agentId") {
        handled.insert("agentId".to_owned());
    }
    let is_sidechain = obj.get("isSidechain").and_then(Value::as_bool);
    if matches!(obj.get("isSidechain"), None | Some(Value::Null) | Some(Value::Bool(_))) && obj.contains_key("isSidechain") {
        handled.insert("isSidechain".to_owned());
    }
    let mut is_meta = obj.get("isMeta").and_then(Value::as_bool);
    if matches!(obj.get("isMeta"), None | Some(Value::Null) | Some(Value::Bool(_))) && obj.contains_key("isMeta") {
        handled.insert("isMeta".to_owned());
    }

    let origin_val = match record_type {
        "attachment" => {
            let att = obj.get("attachment").and_then(Value::as_object);
            if subtype.is_none() {
                subtype = att.and_then(|a| a.get("type")).and_then(Value::as_str);
            }
            sanitize_origin(
                att.and_then(|a| a.get("origin")),
                &mut omitted,
                "attachment.origin",
            )
            .0
        }
        _ => match obj.get("origin") {
            Some(Value::Object(_)) => {
                handled.insert("origin".to_owned());
                sanitize_origin(obj.get("origin"), &mut omitted, "origin").0
            }
            Some(Value::Null) => {
                handled.insert("origin".to_owned());
                Value::Null
            }
            _ => Value::Null,
        },
    };

    if record_type == "progress" && subtype.is_none() {
        subtype = obj
            .get("data")
            .and_then(Value::as_object)
            .and_then(|d| d.get("type"))
            .and_then(Value::as_str);
    }

    let message_val = match record_type {
        "user" | "assistant" => {
            if obj.contains_key("message") {
                handled.insert("message".to_owned());
            }
            sanitize_message_value(obj.get("message"), &mut omitted)
        }
        _ => Value::Null,
    };

    rec.insert("subtype".into(), json!(subtype));
    rec.insert("uuid".into(), json!(uuid));
    rec.insert("parent_uuid".into(), json!(parent_uuid));
    rec.insert("session_id".into(), json!(session_id));
    rec.insert("timestamp".into(), json!(timestamp));
    rec.insert("agent_id".into(), json!(agent_id));
    rec.insert("is_sidechain".into(), json!(is_sidechain));
    rec.insert("origin".into(), origin_val);
    rec.insert("message".into(), message_val);

    match record_type {
        "user" => copy_sanitized_aliased_fields(
            obj,
            &mut rec,
            &mut omitted,
            &mut handled,
            &[
                ("isCompactSummary", "is_compact_summary"),
                ("isVisibleInTranscriptOnly", "is_visible_in_transcript_only"),
                ("isQueuedCommand", "is_queued_command"),
                ("isCompletedLocalCommand", "is_completed_local_command"),
                ("interruptedByShutdown", "interrupted_by_shutdown"),
                ("teamName", "team_name"),
                ("permissionMode", "permission_mode"),
                ("permissionDecision", "permission_decision"),
                ("sourceToolAssistantUUID", "source_tool_assistant_uuid"),
                ("toolUseResult", "tool_use_result"),
                ("toolResultRewritten", "tool_result_rewritten"),
                ("toolDenialUnanswered", "tool_denial_unanswered"),
                ("toolDenialKind", "tool_denial_kind"),
                ("toolCallEnded", "tool_call_ended"),
            ],
        ),
        "assistant" => copy_sanitized_aliased_fields(
            obj,
            &mut rec,
            &mut omitted,
            &mut handled,
            &[
                ("effort", "effort"),
                ("perTurnEffort", "per_turn_effort"),
                ("requestedModel", "requested_model"),
                ("requestId", "request_id"),
                ("apiBlockIndex", "api_block_index"),
                ("attributionAgent", "attribution_agent"),
                ("thinkingDisplay", "thinking_display"),
                ("thinkingDurationMs", "thinking_duration_ms"),
                ("toolInputStreamMs", "tool_input_stream_ms"),
            ],
        ),
        "system" => {
            if obj.contains_key("systemPrompt") {
                handled.insert("systemPrompt".to_owned());
                omitted.push("systemPrompt".into());
            }
            copy_sanitized_aliased_fields(
                obj,
                &mut rec,
                &mut omitted,
                &mut handled,
                &[
                    ("level", "level"),
                    ("compactMetadata", "compact_metadata"),
                    ("logicalParentUuid", "logical_parent_uuid"),
                    ("durationMs", "duration_ms"),
                    ("hookCount", "hook_count"),
                    ("hookInfos", "hook_infos"),
                    ("preventedContinuation", "prevented_continuation"),
                    ("stopReason", "stop_reason"),
                    ("hasOutput", "has_output"),
                    ("error", "error"),
                    ("retryInMs", "retry_in_ms"),
                    ("retryAttempt", "retry_attempt"),
                    ("maxRetries", "max_retries"),
                ],
            );
            if let Some(content) = obj.get("content") {
                handled.insert("content".to_owned());
                rec.insert(
                    "content".into(),
                    sanitize_value(content, "content", &mut omitted),
                );
            }
        }
        "attachment" => {
            for key in ["attachment", "rendered", "systemPrompt"] {
                if obj.contains_key(key) {
                    handled.insert(key.to_owned());
                    omitted.push(key.into());
                }
            }
            if let Some(att) = obj.get("attachment").and_then(Value::as_object)
                && let Some(att_meta) = att.get("isMeta").and_then(Value::as_bool)
                && is_meta.is_none()
            {
                is_meta = Some(att_meta);
            }
        }
        "permission-mode" => copy_sanitized_aliased_fields(
            obj,
            &mut rec,
            &mut omitted,
            &mut handled,
            &[("permissionMode", "permission_mode")],
        ),
        "queue-operation" => {
            copy_sanitized_aliased_fields(
                obj,
                &mut rec,
                &mut omitted,
                &mut handled,
                &[("operation", "operation")],
            );
            let has_content = obj.contains_key("content");
            rec.insert("has_content".into(), Value::Bool(has_content));
            if has_content {
                handled.insert("content".to_owned());
                omitted.push("content".into());
            }
        }
        "progress" => {
            copy_sanitized_aliased_fields(
                obj,
                &mut rec,
                &mut omitted,
                &mut handled,
                &[
                    ("toolUseID", "tool_use_id"),
                    ("parentToolUseID", "parent_tool_use_id"),
                ],
            );
            if obj.contains_key("data") {
                handled.insert("data".to_owned());
                omitted.push("data".into());
            }
        }
        "custom-title" | "agent-name" | "tag" | "mode" => copy_sanitized_aliased_fields(
            obj,
            &mut rec,
            &mut omitted,
            &mut handled,
            &[
                ("customTitle", "custom_title"),
                ("agentName", "agent_name"),
                ("tag", "tag"),
                ("mode", "mode"),
            ],
        ),
        _ => {}
    }

    rec.insert("is_meta".into(), json!(is_meta));

    let mut extra = serde_json::Map::new();
    for (k, v) in obj {
        if handled.contains(k) {
            continue;
        }
        if is_sensitive_key(k) {
            omitted.push(k.clone());
            continue;
        }
        extra.insert(k.clone(), sanitize_value(v, k, &mut omitted));
    }
    rec.insert("extra".into(), Value::Object(extra));

    let is_redacted = !omitted.is_empty();
    rec.insert("redacted".into(), Value::Bool(is_redacted));
    rec.insert("omitted_fields".into(), json!(omitted));
    Value::Object(rec)
}

struct SessionScanResult {
    total_lines: usize,
    total_records: usize,
    total_excluded: usize,
    excluded_truncated: bool,
    scan_limit_reason: Option<&'static str>,
    branches: Vec<Value>,
    excluded: Vec<Value>,
    records: Vec<Value>,
}

#[allow(clippy::too_many_arguments)]
fn scan_session_jsonl(
    path: &Path,
    expected_uid: Option<u32>,
    missing_err: &str,
    session_id: &str,
    agent_filter: Option<&str>,
    type_filter: Option<&[String]>,
    offset: usize,
    limit: usize,
    max_scan_bytes: u64,
    max_scan_lines: usize,
) -> Result<SessionScanResult> {
    let (file, _) = open_regular_nofollow(path, expected_uid, missing_err, None)?;
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut bytes_read: u64 = 0;
    let mut physical_line: usize = 0;
    let mut non_empty_count: usize = 0;
    let mut matched_count: usize = 0;
    let mut total_excluded: usize = 0;
    let mut excluded_truncated = false;
    let mut scan_limit_reason: Option<&'static str> = None;

    let mut children_by_parent: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();
    let mut records = Vec::new();
    let mut excluded = Vec::new();

    loop {
        buf.clear();
        let bytes = reader
            .by_ref()
            .take(MAX_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut buf)
            .map_err(|_| "failed to read transcript line")?;
        if bytes == 0 {
            break;
        }
        if buf.len() > MAX_LINE_BYTES {
            return Err("transcript line exceeded size limit".into());
        }
        if bytes_read.saturating_add(bytes as u64) > max_scan_bytes {
            scan_limit_reason = Some("max_file_bytes");
            break;
        }
        bytes_read += bytes as u64;
        physical_line += 1;
        let line = std::str::from_utf8(&buf)
            .map_err(|_| "transcript contains invalid UTF-8")?
            .trim();
        if line.is_empty() {
            continue;
        }
        if non_empty_count >= max_scan_lines {
            scan_limit_reason = Some("max_lines");
            break;
        }
        non_empty_count += 1;

        let val: Value =
            serde_json::from_str(line).map_err(|_| "transcript contains invalid JSON")?;
        let obj = val
            .as_object()
            .ok_or("transcript line is not a JSON object")?;

        let record_type = obj
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("transcript record missing valid type")?;

        match obj.get("sessionId") {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if s == session_id => {}
            Some(_) => {
                return Err("transcript record sessionId does not match requested session".into());
            }
        }
        if let Some(expected_agent) = agent_filter {
            match obj.get("agentId") {
                None | Some(Value::Null) => {}
                Some(Value::String(s)) if s == expected_agent => {}
                Some(_) => {
                    return Err(
                        "transcript record agentId does not match requested subagent".into(),
                    );
                }
            }
        }

        let uuid = obj.get("uuid").and_then(Value::as_str);
        let parent_uuid = obj.get("parentUuid").and_then(Value::as_str);
        if let Some(u) = uuid {
            children_by_parent
                .entry(parent_uuid.map(str::to_owned))
                .or_default()
                .push(u.to_owned());
        }

        if !is_included_record_type(record_type) {
            total_excluded += 1;
            if excluded.len() < MAX_EXCLUDED_ITEMS {
                excluded.push(json!({
                    "line": physical_line,
                    "type": record_type,
                    "uuid": uuid,
                    "parent_uuid": parent_uuid,
                    "reason": exclusion_reason(record_type),
                }));
            } else {
                excluded_truncated = true;
            }
            continue;
        }

        let matches_filter = match type_filter {
            Some(allowed) => allowed.iter().any(|a| a == record_type),
            None => true,
        };
        if matches_filter {
            let idx = matched_count;
            matched_count += 1;
            if idx >= offset && records.len() < limit {
                records.push(project_included_record(physical_line, record_type, obj));
            }
        }
    }

    let branches: Vec<Value> = children_by_parent
        .into_iter()
        .filter(|(_, children)| children.len() > 1)
        .map(|(parent_uuid, children)| {
            json!({
                "parent_uuid": parent_uuid,
                "children": children,
            })
        })
        .collect();

    Ok(SessionScanResult {
        total_lines: non_empty_count,
        total_records: matched_count,
        total_excluded,
        excluded_truncated,
        scan_limit_reason,
        branches,
        excluded,
        records,
    })
}

fn handle_session_messages(args: &[String]) -> Result<Output> {
    let matches = SESSION_MESSAGES
        .contract
        .unwrap()
        .parser()
        .no_binary_name(true)
        .try_get_matches_from(args)?;
    let session_id = matches.get_one::<String>("SESSION_ID").unwrap();
    let agent_filter = matches.get_one::<String>("agent").map(String::as_str);
    if let Some(agent_id) = agent_filter
        && !valid_agent_id(agent_id)
    {
        return Err("expected subagent ID".into());
    }
    let (limit, offset) = parse_messages_pagination(&matches)?;
    let type_filter = parse_type_filter(&matches)?;

    let (uid, project_store, parent_transcript) =
        resolve_session_store(matches.get_one::<String>("project").unwrap(), session_id)?;

    let (target_path, missing_err) = if let Some(agent_id) = agent_filter {
        let session_dir = project_store.join(session_id);
        ensure_owned_dir(&session_dir, uid, "no matching persisted subagent transcript")?;
        let subagents_dir = session_dir.join("subagents");
        ensure_owned_dir(
            &subagents_dir,
            uid,
            "no matching persisted subagent transcript",
        )?;
        (
            subagents_dir.join(format!("agent-{agent_id}.jsonl")),
            "no matching persisted subagent transcript",
        )
    } else {
        (parent_transcript, "no matching persisted session")
    };

    let scan = scan_session_jsonl(
        &target_path,
        Some(uid),
        missing_err,
        session_id,
        agent_filter,
        type_filter.as_deref(),
        offset,
        limit,
        MAX_FILE_BYTES,
        MAX_LINES,
    )?;

    let end = offset.saturating_add(scan.records.len());
    let page_truncated = end < scan.total_records;
    let truncated = page_truncated || scan.scan_limit_reason.is_some();
    let truncation_reason = scan
        .scan_limit_reason
        .or_else(|| page_truncated.then_some("limit"));
    let next_offset = page_truncated.then_some(end);

    Ok(Output::Json(json!({
        "session_id": session_id,
        "agent_id": agent_filter,
        "scope": if agent_filter.is_some() { "subagent" } else { "root" },
        "total_lines": scan.total_lines,
        "total_records": scan.total_records,
        "offset": offset,
        "limit": limit,
        "max_limit": MAX_MESSAGES_LIMIT,
        "next_offset": next_offset,
        "truncated": truncated,
        "truncation_reason": truncation_reason,
        "type_filter": type_filter,
        "branches": scan.branches,
        "total_excluded": scan.total_excluded,
        "excluded_truncated": scan.excluded_truncated,
        "excluded": scan.excluded,
        "records": scan.records,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_project_dir_short_and_hashed_long_paths() {
        assert_eq!(
            encode_project_dir("/private/tmp/my_proj.v1"),
            "-private-tmp-my-proj-v1"
        );
        let long = format!("/tmp/{}", "a".repeat(220));
        let encoded = encode_project_dir(&long);
        assert!(encoded.len() > 200);
        assert!(encoded.starts_with(&format!("-tmp-{}", "a".repeat(195))));
        assert_eq!(encoded.chars().nth(200), Some('-'));
    }

    #[test]
    fn validates_agent_ids_for_metadata() {
        assert!(valid_agent_id("a19ead8709a9806a5"));
        assert!(valid_agent_id("agent_1-ok"));
        for bad in ["", "-flag", "..", "../escape", "a.b", "a/b", "a\\b", "a b", "a\nb"] {
            assert!(!valid_agent_id(bad), "expected {bad:?} rejected");
        }
    }

    #[test]
    fn sensitive_key_detection_catches_secrets_without_false_positives() {
        for sensitive in [
            "thinking",
            "signature",
            "systemPrompt",
            "system_prompt",
            "encryptedContent",
            "apiKey",
            "api_key",
            "x-api-key",
            "authToken",
            "access_token",
            "refresh_token",
            "secret",
            "clientSecret",
            "password",
            "credential",
            "authorization",
            "cookie",
            "token",
        ] {
            assert!(is_sensitive_key(sensitive), "expected sensitive: {sensitive}");
        }
        for safe in [
            "input_tokens",
            "output_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
            "thinkingDisplay",
            "thinkingDurationMs",
            "promptId",
            "promptSource",
            "sessionId",
            "apiBlockIndex",
            "requestedModel",
            "totalCostUSD",
            "toolUseResult",
        ] {
            assert!(!is_sensitive_key(safe), "expected safe: {safe}");
        }
    }

    #[test]
    fn scan_session_jsonl_bounds_bytes_and_lines_without_upfront_failure() {
        let dir = std::env::temp_dir().join(format!("harnctl-scan-bounds-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("bounds.jsonl");
        let sid = "66666666-6666-4666-8666-666666666666";
        let lines: Vec<String> = (1..=10)
            .map(|i| {
                format!(
                    r#"{{"type":"user","uuid":"u{i}","parentUuid":null,"sessionId":"{sid}","message":{{"role":"user","content":"msg-{i}"}}}}"#
                )
            })
            .collect();
        fs::write(&file, lines.join("\n") + "\n").unwrap();

        let line_capped = scan_session_jsonl(
            &file,
            None,
            "missing",
            sid,
            None,
            None,
            0,
            2,
            1024 * 1024,
            4,
        )
        .unwrap();
        assert_eq!(line_capped.total_lines, 4);
        assert_eq!(line_capped.total_records, 4);
        assert_eq!(line_capped.records.len(), 2);
        assert_eq!(line_capped.scan_limit_reason, Some("max_lines"));

        let first_line_len = lines[0].len() as u64 + 1;
        let byte_capped = scan_session_jsonl(
            &file,
            None,
            "missing",
            sid,
            None,
            None,
            0,
            1,
            first_line_len * 3 + 5,
            100,
        )
        .unwrap();
        assert_eq!(byte_capped.total_lines, 3);
        assert_eq!(byte_capped.records.len(), 1);
        assert_eq!(byte_capped.scan_limit_reason, Some("max_file_bytes"));

        let _ = fs::remove_dir_all(&dir);
    }
}
