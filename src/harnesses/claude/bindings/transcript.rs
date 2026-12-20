use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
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

pub const BINDINGS: &[Binding] = &[MESSAGE_LINEAGE, TURN_SETTINGS, MESSAGE_ORIGIN];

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
