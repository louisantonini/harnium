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
    ("limit", Shape::Nullable(&Shape::Integer)),
    ("truncated", Shape::Boolean),
    ("type_filter", Shape::Nullable(&Shape::Array(&Shape::String))),
    ("branches", Shape::Array(&LINEAGE_BRANCH_SHAPE)),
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
    ("finished", Shape::Boolean),
    ("stopped_by_user", Shape::Boolean),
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
    max_bytes: u64,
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
    if meta.len() > max_bytes {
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
    if fmeta.len() > max_bytes {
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
    let (file, file_len) = open_regular_nofollow(path, expected_uid, missing_err, MAX_FILE_BYTES)?;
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
        if k == "body" {
            body_omitted = true;
            omitted.push(format!("{prefix}.body"));
            continue;
        }
        out.insert(k.clone(), v.clone());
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

fn ensure_owned_file(path: &Path, expected_uid: u32, missing_err: &str, max_bytes: u64) -> Result<u64> {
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
    if meta.uid() != expected_uid {
        return Err("transcript file must be owned by current user".into());
    }
    if meta.len() > max_bytes {
        return Err("transcript file exceeded size limit".into());
    }
    Ok(meta.len())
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
        MAX_META_BYTES,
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
    let finished = optional_bool(obj, "finished")?.unwrap_or(false);
    let stopped_by_user = optional_bool(obj, "stoppedByUser")?.unwrap_or(false);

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
    ensure_owned_file(
        &parent_transcript,
        uid,
        "no matching persisted session",
        MAX_FILE_BYTES,
    )?;
    Ok((uid, project_store, parent_transcript))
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

fn parse_messages_pagination(matches: &clap::ArgMatches) -> Result<(Option<usize>, usize)> {
    let limit = match matches.get_one::<String>("limit") {
        Some(raw) => {
            let n: usize = raw
                .parse()
                .map_err(|_| "expected positive integer for --limit")?;
            if n == 0 {
                return Err("expected positive integer for --limit".into());
            }
            Some(n)
        }
        None => None,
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

fn sanitize_content_block(idx: usize, blk: &Value, omitted: &mut Vec<String>) -> Value {
    let Some(obj) = blk.as_object() else {
        return blk.clone();
    };
    match obj.get("type").and_then(Value::as_str).unwrap_or("") {
        "thinking" => {
            omitted.push(format!("message.content[{idx}].thinking"));
            json!({ "type": "thinking", "redacted": true })
        }
        "redacted_thinking" => {
            omitted.push(format!("message.content[{idx}].data"));
            json!({ "type": "redacted_thinking", "redacted": true })
        }
        _ => {
            let mut copy = obj.clone();
            let mut redacted = false;
            for key in ["thinking", "signature", "systemPrompt"] {
                if copy.remove(key).is_some() {
                    omitted.push(format!("message.content[{idx}].{key}"));
                    redacted = true;
                }
            }
            if redacted {
                copy.insert("redacted".into(), Value::Bool(true));
            }
            Value::Object(copy)
        }
    }
}

fn sanitize_message_value(msg: Option<&Value>, omitted: &mut Vec<String>) -> Value {
    let Some(val) = msg else {
        return Value::Null;
    };
    let Some(obj) = val.as_object() else {
        return val.clone();
    };
    let mut out = obj.clone();
    if let Some(Value::Array(blocks)) = obj.get("content") {
        let sanitized: Vec<Value> = blocks
            .iter()
            .enumerate()
            .map(|(idx, blk)| sanitize_content_block(idx, blk, omitted))
            .collect();
        out.insert("content".into(), Value::Array(sanitized));
    }
    Value::Object(out)
}

fn copy_aliased_fields(
    src: &serde_json::Map<String, Value>,
    dst: &mut serde_json::Map<String, Value>,
    fields: &[(&str, &str)],
) {
    for &(src_key, dst_key) in fields {
        if let Some(val) = src.get(src_key) {
            dst.insert(dst_key.to_owned(), val.clone());
        }
    }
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

enum ProjectedRecord {
    Included(serde_json::Map<String, Value>),
    Excluded(Value),
}

fn project_transcript_record(
    line_num: usize,
    record_type: &str,
    obj: &serde_json::Map<String, Value>,
) -> ProjectedRecord {
    let uuid = obj.get("uuid").and_then(Value::as_str);
    let parent_uuid = obj.get("parentUuid").and_then(Value::as_str);

    if !matches!(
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
    ) {
        return ProjectedRecord::Excluded(json!({
            "line": line_num,
            "type": record_type,
            "uuid": uuid,
            "parent_uuid": parent_uuid,
            "reason": exclusion_reason(record_type),
        }));
    }

    let mut omitted = Vec::new();
    let mut subtype: Option<&str> = obj.get("subtype").and_then(Value::as_str);
    let (origin_val, _) = match record_type {
        "attachment" => {
            let att = obj.get("attachment").and_then(Value::as_object);
            subtype = att.and_then(|a| a.get("type")).and_then(Value::as_str);
            sanitize_origin(att.and_then(|a| a.get("origin")), &mut omitted, "attachment.origin")
        }
        _ => sanitize_origin(obj.get("origin"), &mut omitted, "origin"),
    };

    if record_type == "progress" && subtype.is_none() {
        subtype = obj
            .get("data")
            .and_then(Value::as_object)
            .and_then(|d| d.get("type"))
            .and_then(Value::as_str);
    }

    let message_val = match record_type {
        "user" | "assistant" => sanitize_message_value(obj.get("message"), &mut omitted),
        _ => Value::Null,
    };

    let mut rec = serde_json::Map::new();
    rec.insert("line".into(), json!(line_num));
    rec.insert("type".into(), json!(record_type));
    rec.insert("subtype".into(), json!(subtype));
    rec.insert("uuid".into(), json!(uuid));
    rec.insert("parent_uuid".into(), json!(parent_uuid));
    rec.insert(
        "session_id".into(),
        json!(obj.get("sessionId").and_then(Value::as_str)),
    );
    rec.insert(
        "timestamp".into(),
        json!(obj.get("timestamp").and_then(Value::as_str)),
    );
    rec.insert(
        "agent_id".into(),
        json!(obj.get("agentId").and_then(Value::as_str)),
    );
    rec.insert(
        "is_sidechain".into(),
        json!(obj.get("isSidechain").and_then(Value::as_bool)),
    );
    rec.insert(
        "is_meta".into(),
        json!(obj.get("isMeta").and_then(Value::as_bool)),
    );
    rec.insert("origin".into(), origin_val);
    rec.insert("message".into(), message_val);

    match record_type {
        "user" => copy_aliased_fields(
            obj,
            &mut rec,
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
        "assistant" => copy_aliased_fields(
            obj,
            &mut rec,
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
                omitted.push("systemPrompt".into());
            }
            copy_aliased_fields(
                obj,
                &mut rec,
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
            if let Some(Value::String(s)) = obj.get("content") {
                rec.insert("content".into(), Value::String(s.clone()));
            }
        }
        "attachment" => {
            for key in ["attachment", "rendered", "systemPrompt"] {
                if obj.contains_key(key) {
                    omitted.push(key.into());
                }
            }
            if let Some(att) = obj.get("attachment").and_then(Value::as_object)
                && let Some(is_meta) = att.get("isMeta").and_then(Value::as_bool)
                && rec.get("is_meta") == Some(&Value::Null)
            {
                rec.insert("is_meta".into(), Value::Bool(is_meta));
            }
        }
        "permission-mode" => copy_aliased_fields(obj, &mut rec, &[("permissionMode", "permission_mode")]),
        "queue-operation" => {
            copy_aliased_fields(obj, &mut rec, &[("operation", "operation")]);
            let has_content = obj.contains_key("content");
            rec.insert("has_content".into(), Value::Bool(has_content));
            if has_content {
                omitted.push("content".into());
            }
        }
        "progress" => {
            copy_aliased_fields(
                obj,
                &mut rec,
                &[
                    ("toolUseID", "tool_use_id"),
                    ("parentToolUseID", "parent_tool_use_id"),
                ],
            );
            if obj.contains_key("data") {
                omitted.push("data".into());
            }
        }
        "custom-title" | "agent-name" | "tag" | "mode" => copy_aliased_fields(
            obj,
            &mut rec,
            &[
                ("customTitle", "custom_title"),
                ("agentName", "agent_name"),
                ("tag", "tag"),
                ("mode", "mode"),
            ],
        ),
        _ => {}
    }

    let is_redacted = !omitted.is_empty() || record_type == "attachment";
    rec.insert("redacted".into(), Value::Bool(is_redacted));
    rec.insert("omitted_fields".into(), json!(omitted));
    ProjectedRecord::Included(rec)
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

    let mut children_by_parent: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();
    let mut included = Vec::new();
    let mut excluded = Vec::new();

    let total_lines = stream_jsonl_lines(&target_path, Some(uid), missing_err, |line_num, obj| {
        let record_type = obj
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("transcript record missing valid type")?;

        if let Some(uuid) = obj.get("uuid").and_then(Value::as_str) {
            let parent_uuid = obj
                .get("parentUuid")
                .and_then(Value::as_str)
                .map(str::to_owned);
            children_by_parent
                .entry(parent_uuid)
                .or_default()
                .push(uuid.to_owned());
        }

        match project_transcript_record(line_num, record_type, obj) {
            ProjectedRecord::Included(rec) => included.push(Value::Object(rec)),
            ProjectedRecord::Excluded(ex) => excluded.push(ex),
        }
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

    let filtered: Vec<Value> = match &type_filter {
        Some(allowed) => included
            .into_iter()
            .filter(|rec| {
                rec.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| allowed.iter().any(|a| a == t))
            })
            .collect(),
        None => included,
    };

    let total_records = filtered.len();
    let start = offset.min(total_records);
    let end = match limit {
        Some(l) => start.saturating_add(l).min(total_records),
        None => total_records,
    };
    let truncated = limit.is_some() && end < total_records;
    let records = filtered[start..end].to_vec();

    Ok(Output::Json(json!({
        "session_id": session_id,
        "agent_id": agent_filter,
        "scope": if agent_filter.is_some() { "subagent" } else { "root" },
        "total_lines": total_lines,
        "total_records": total_records,
        "offset": offset,
        "limit": limit,
        "truncated": truncated,
        "type_filter": type_filter,
        "branches": branches,
        "excluded": excluded,
        "records": records,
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
}
