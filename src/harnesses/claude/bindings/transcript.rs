use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::MetadataExt;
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
]);

const ORIGIN_SHAPE: Shape = Shape::Object(&[("entries", Shape::Array(&ORIGIN_ENTRY_SHAPE))]);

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
    "--file PATH  Read recorded message provenance, including peer delivery",
    "<CLAUDE_CONFIG_DIR>/projects/<project>/<session-id>.jsonl · origin.kind",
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

fn stream_jsonl<F>(path: &Path, mut on_record: F) -> Result<()>
where
    F: FnMut(&serde_json::Map<String, Value>) -> Result<()>,
{
    let meta = fs::symlink_metadata(path).map_err(|_| "failed to stat transcript file")?;
    if !meta.file_type().is_file() {
        return Err("transcript path is not a regular file".into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err("transcript file exceeded size limit".into());
    }
    let file = File::open(path).map_err(|_| "failed to open transcript file")?;
    let mut reader = BufReader::new(file.take(meta.len()));
    let mut buf = Vec::new();
    let mut line_count = 0usize;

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
        line_count += 1;
        if line_count > MAX_LINES {
            return Err("transcript exceeded line count limit".into());
        }
        let line = std::str::from_utf8(&buf)
            .map_err(|_| "transcript contains invalid UTF-8")?
            .trim();
        if line.is_empty() {
            continue;
        }
        let val: Value =
            serde_json::from_str(line).map_err(|_| "transcript contains invalid JSON")?;
        let obj = val
            .as_object()
            .ok_or("transcript line is not a JSON object")?;
        on_record(obj)?;
    }
    Ok(())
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

fn handle_origin(args: &[String]) -> Result<Output> {
    let path = parse_file_arg(args)?;
    let mut entries = Vec::new();

    stream_jsonl(Path::new(&path), |obj| {
        let Some(origin_kind) = obj
            .get("origin")
            .and_then(Value::as_object)
            .and_then(|o| o.get("kind"))
            .and_then(Value::as_str)
        else {
            return Ok(());
        };
        let uuid = obj.get("uuid").and_then(Value::as_str);
        let parent_uuid = obj.get("parentUuid").and_then(Value::as_str);
        entries.push(json!({
            "uuid": uuid,
            "parent_uuid": parent_uuid,
            "origin_kind": origin_kind,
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
    ensure_owned_file(
        path,
        expected_uid,
        "no matching persisted subagent metadata",
        MAX_META_BYTES,
    )?;
    let file = File::open(path).map_err(|_| "failed to open subagent metadata file")?;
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

fn handle_subagent_metadata(args: &[String]) -> Result<Output> {
    let matches = SUBAGENT_METADATA
        .contract
        .unwrap()
        .parser()
        .no_binary_name(true)
        .try_get_matches_from(args)?;
    let project = validate_project_dir(matches.get_one::<String>("project").unwrap())?;
    let project_str = project.to_str().ok_or("expected UTF-8 project path")?;
    let session_id = matches.get_one::<String>("SESSION_ID").unwrap();
    if !super::launch::uuid(session_id) {
        return Err("expected session UUID".into());
    }
    let agent_filter = matches.get_one::<String>("agent").map(String::as_str);
    if let Some(agent_id) = agent_filter
        && !valid_agent_id(agent_id)
    {
        return Err("expected subagent ID".into());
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
