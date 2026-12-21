#[path = "subagent_history.rs"]
mod subagent_history;
pub(super) use subagent_history::ROOT_TRANSCRIPT;

use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub(super) const LIMIT: u64 = 4 * 1024 * 1024;
const MAX_ACTIVITY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ACTIVITY_LINES: usize = 65_536;
const DESCRIPTOR: Shape = Shape::Object(&[
    ("type_name", Shape::Nullable(&Shape::String)),
    ("role", Shape::Nullable(&Shape::String)),
]);
const CHILD: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("registry_state", Shape::String),
    ("spawn_step", Shape::Nullable(&Shape::Integer)),
    ("descriptor", Shape::Nullable(&DESCRIPTOR)),
    ("workspace_uris", Shape::Nullable(&Shape::Array(&Shape::String))),
    ("omitted_fields", Shape::Array(&Shape::String)),
]);
const STEP_TOOL_CALL: Shape = Shape::Object(&[
    ("id", Shape::Nullable(&Shape::String)),
    ("name", Shape::String),
    ("status", Shape::Nullable(&Shape::String)),
    ("omitted_fields", Shape::Array(&Shape::String)),
]);
pub(super) const STEP: Shape = Shape::Object(&[
    ("step", Shape::Integer),
    ("type", Shape::String),
    ("status", Shape::String),
    ("source", Shape::String),
    ("created_at", Shape::String),
    ("model", Shape::Nullable(&Shape::String)),
    ("input_tokens", Shape::Nullable(&Shape::Integer)),
    ("output_tokens", Shape::Nullable(&Shape::Integer)),
    ("cache_read_tokens", Shape::Nullable(&Shape::Integer)),
    ("error", Shape::Nullable(&Shape::String)),
    ("truncated_fields", Shape::Array(&Shape::String)),
    ("tool_calls", Shape::Array(&STEP_TOOL_CALL)),
    ("omitted_fields", Shape::Array(&Shape::String)),
]);
const EVENT: Shape = Shape::Object(&[
    ("root", Shape::String),
    ("child", Shape::String),
    ("event", Shape::String),
    ("model", Shape::Nullable(&Shape::String)),
    ("invocation", Shape::Nullable(&Shape::Integer)),
    ("fully_idle", Shape::Nullable(&Shape::Boolean)),
]);

fn parent_args() -> Vec<Arg> {
    vec![
        option("brain", "DIR")
            .required(true)
            .help("Absolute non-symlink AGY brain directory containing conversation directories"),
        option("parent", "ID")
            .required(true)
            .help("Parent conversation UUID (see `cli conversations list` or `acp session list`)"),
    ]
}

pub(super) const fn local(handler: fn(&ArgMatches) -> Result<Output>) -> Implementation {
    Implementation {
        id: "agy-files",
        mechanism: crate::core::Mechanism::Filesystem,
        custom: true,
        target: Target::Library(handler),
    }
}

fn activity_args() -> Vec<Arg> {
    let mut args = parent_args();
    args.extend([
        option("child", "ID")
            .required(true)
            .help("Registered child conversation UUID (see `conversation subagent list`)"),
        option("limit", "COUNT").help("Latest steps, 1 to 256 (default 20)"),
    ]);
    args
}

pub const BINDINGS: &[Binding] = &[
    Binding::new(
        "subagents.list",
        "List direct children recorded by a parent, including idle agents",
        "AGY 1.5.31 · <parent>/.system_generated/subagents/<child>.json",
        &local(list),
    )
    .bind(Contract::read(
        "conversation subagent list",
        parent_args,
        Shape::Object(&[
            ("parent", Shape::String),
            ("children", Shape::Array(&CHILD)),
        ]),
    )),
    Binding::new(
        "subagents.activity",
        "Read the latest recorded steps of a registered child without message content",
        "AGY 1.5.31 · <child>/.system_generated/logs/transcript.jsonl",
        &local(activity),
    )
    .bind(Contract::read(
        "conversation subagent activity",
        activity_args,
        Shape::Object(&[
            ("parent", Shape::String),
            ("child", Shape::String),
            ("limit", Shape::Integer),
            ("total_steps", Shape::Integer),
            ("omitted_steps", Shape::Integer),
            ("truncated", Shape::Boolean),
            ("truncation_reason", Shape::Nullable(&Shape::String)),
            ("steps", Shape::Array(&STEP)),
        ]),
    )),
    subagent_history::TRANSCRIPT,
    subagent_history::MESSAGES,
];
pub const HOOKS: &[Binding] = &[Binding::new(
    "subagents.events",
    "Filter AGY hook payloads on stdin by root and emit descendant lifecycle events as NDJSON",
    "AGY 1.5.31 · hooks.json · conversationId, rootConversationId, hookEventName, fullyIdle",
    &Implementation {
        id: "agy-hook-input",
        mechanism: crate::core::Mechanism::Stdin,
        custom: false,
        target: Target::Library(events),
    },
)
.bind(Contract {
    path: "hooks subagent events",
    args: || {
        vec![
            option("root", "ID")
                .required(true)
                .help("Root conversation UUID to filter descendant AGY hook payloads read from stdin"),
        ]
    },
    effect: Effect::Observe,
    response: Response::Stream(EVENT),
})];

pub(super) fn id<'a>(m: &'a ArgMatches, k: &str) -> Result<&'a str> {
    m.get_one::<String>(k)
        .map(String::as_str)
        .filter(|s| super::valid_id(s))
        .ok_or_else(|| format!("invalid --{k} conversation ID").into())
}

pub(super) fn directory(root: &Path, parts: &[&str]) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for part in parts {
        path.push(part);
        if !path.symlink_metadata()?.is_dir() {
            return Err("expected AGY directory without symbolic links".into());
        }
    }
    Ok(path)
}

pub(super) fn reader(path: &Path) -> Result<BufReader<fs::File>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err("expected regular AGY file".into());
    }
    Ok(BufReader::new(file))
}

pub(super) fn validate_opt_str<'a>(
    v: Option<&'a Value>,
    field: &str,
) -> Result<Option<&'a str>> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(format!("invalid AGY string field `{field}`").into()),
    }
}

pub(super) fn parse_u64_arg(m: &ArgMatches, key: &str, default: u64) -> Result<u64> {
    match m.get_one::<String>(key) {
        None => Ok(default),
        Some(raw) => raw
            .parse::<u64>()
            .map_err(|_| format!("invalid --{key} integer").into()),
    }
}

fn optional_str_field<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err("invalid AGY child descriptor".into()),
    }
}

fn optional_u64_field(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<u64>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| "invalid AGY child descriptor".into()),
        Some(_) => Err("invalid AGY child descriptor".into()),
    }
}

fn is_safe_workspace_uri(uri: &str) -> bool {
    if uri.contains(['?', '#']) {
        return false;
    }
    if let Some((_, rest)) = uri.split_once("://") {
        let authority = rest.split('/').next().unwrap_or("");
        if authority.contains('@') {
            return false;
        }
    }
    true
}

fn parse_descriptor(
    obj: &serde_json::Map<String, Value>,
    omitted: &mut Vec<String>,
) -> Result<Option<Value>> {
    match obj.get("subagentDescriptor") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(desc)) => {
            let type_name = optional_str_field(desc, "typeName")?;
            let role = optional_str_field(desc, "role")?;
            for key in desc.keys() {
                if !matches!(key.as_str(), "typeName" | "role") {
                    omitted.push(format!("subagentDescriptor.{key}"));
                }
            }
            Ok(Some(json!({"type_name": type_name, "role": role})))
        }
        Some(_) => Err("invalid AGY child descriptor".into()),
    }
}

fn parse_workspace_uris(
    obj: &serde_json::Map<String, Value>,
    omitted: &mut Vec<String>,
) -> Result<Option<Vec<String>>> {
    match obj.get("workspaceUris") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut uris = Vec::with_capacity(items.len());
            let mut unsafe_uri = false;
            for item in items {
                let s = item.as_str().ok_or("invalid AGY child descriptor")?;
                if s.chars().any(char::is_control) {
                    return Err("invalid AGY child descriptor".into());
                }
                if !is_safe_workspace_uri(s) {
                    unsafe_uri = true;
                }
                uris.push(s.to_owned());
            }
            if unsafe_uri {
                omitted.push("workspaceUris".to_owned());
                return Ok(None);
            }
            Ok(Some(uris))
        }
        Some(_) => Err("invalid AGY child descriptor".into()),
    }
}

fn child_info(dir: &Path, child: &str) -> Result<Value> {
    let mut data = Vec::new();
    reader(&dir.join(format!("{child}.json")))?
        .take(LIMIT + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err("oversized AGY child descriptor".into());
    }
    let v: Value = serde_json::from_slice(&data)?;
    let obj = v.as_object().ok_or("invalid AGY child descriptor")?;
    if obj.get("conversationId").and_then(Value::as_str) != Some(child) {
        return Err("child descriptor ID mismatch".into());
    }
    let state = obj
        .get("state")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("invalid AGY child descriptor")?;
    let spawn_step = optional_u64_field(obj, "spawnStepIndex")?;
    let mut omitted = Vec::new();
    let descriptor = parse_descriptor(obj, &mut omitted)?;
    let workspace_uris = parse_workspace_uris(obj, &mut omitted)?;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "conversationId" | "subagentDescriptor" | "state" | "spawnStepIndex" | "workspaceUris"
        ) {
            omitted.push(key.clone());
        }
    }
    omitted.sort();
    let item = json!({
        "id": child,
        "registry_state": state,
        "spawn_step": spawn_step,
        "descriptor": descriptor,
        "workspace_uris": workspace_uris,
        "omitted_fields": omitted,
    });
    if !CHILD.accepts(&item) {
        return Err("invalid AGY child descriptor".into());
    }
    Ok(item)
}

pub(super) fn brain_dir(m: &ArgMatches) -> Result<PathBuf> {
    let raw = m
        .get_one::<String>("brain")
        .ok_or("missing brain directory")?;
    super::acp::acp_child::validate_safe_dir_arg(raw, "brain")
}

fn inspect(m: &ArgMatches) -> Result<(PathBuf, PathBuf)> {
    let brain = brain_dir(m)?;
    let parent = directory(&brain, &[id(m, "parent")?, ".system_generated"])?;
    Ok((brain, parent))
}

fn list(m: &ArgMatches) -> Result<Output> {
    let (_, parent) = inspect(m)?;
    let mut children = vec![];
    match parent.join("subagents").symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
        Ok(_) => {
            let dir = directory(&parent, &["subagents"])?;
            for entry in fs::read_dir(&dir)? {
                let path = entry?.path();
                if path.extension().is_none_or(|s| s != "json") {
                    continue;
                }
                let child = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| super::valid_id(s))
                    .ok_or("invalid child filename")?;
                if children.len() >= 4096 {
                    return Err("too many subagent records".into());
                }
                children.push(child_info(&dir, child)?);
            }
        }
    }
    children.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(Output::Json(
        json!({"parent":id(m,"parent")?,"children":children}),
    ))
}

pub(super) fn records(
    input: impl BufRead,
    accept: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    records_bounded(input, usize::MAX, accept)
}

pub(super) fn records_bounded(
    mut input: impl BufRead,
    max_lines: usize,
    mut accept: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    let mut buf = Vec::new();
    let mut count: usize = 0;
    loop {
        buf.clear();
        if input.by_ref().take(LIMIT + 1).read_until(b'\n', &mut buf)? == 0 {
            return Ok(());
        }
        if buf.len() as u64 > LIMIT {
            return Err("oversized AGY record".into());
        }
        if count >= max_lines {
            return Err("AGY transcript exceeded line limit".into());
        }
        count += 1;
        accept(serde_json::from_slice(&buf)?)?;
    }
}

pub(super) fn parse_limit(m: &ArgMatches) -> Result<usize> {
    let limit = m
        .get_one::<String>("limit")
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(20);
    if !(1..=256).contains(&limit) {
        return Err("--limit must be 1 to 256".into());
    }
    Ok(limit)
}

fn step_u64(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<u64>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| "invalid AGY transcript step".into()),
        Some(_) => Err("invalid AGY transcript step".into()),
    }
}

fn step_tool_calls(obj: &serde_json::Map<String, Value>) -> Result<Vec<Value>> {
    let Some(raw) = obj.get("tool_calls").filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let items = raw.as_array().ok_or("invalid AGY transcript step")?;
    let mut calls = Vec::with_capacity(items.len());
    for item in items {
        let tc = item.as_object().ok_or("invalid AGY transcript step")?;
        let call_id = validate_opt_str(tc.get("id"), "tool_calls.id")?;
        let name = tc
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("invalid AGY transcript step")?;
        let status = validate_opt_str(tc.get("status"), "tool_calls.status")?;
        let mut omitted: Vec<String> = tc
            .keys()
            .filter(|k| !matches!(k.as_str(), "id" | "name" | "status"))
            .cloned()
            .collect();
        omitted.sort();
        calls.push(json!({
            "id": call_id,
            "name": name,
            "status": status,
            "omitted_fields": omitted,
        }));
    }
    Ok(calls)
}

pub(super) fn parse_step(v: &Value) -> Result<Value> {
    let obj = v.as_object().ok_or("invalid AGY transcript step")?;
    let input_tokens = step_u64(obj, "input_tokens")?;
    let output_tokens = step_u64(obj, "output_tokens")?;
    let cache_read_tokens = step_u64(obj, "cache_read_tokens")?;
    let error = match obj.get("error") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(other.to_string()),
    };
    let truncated_fields = match obj.get("truncated_fields") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned).ok_or("invalid AGY transcript step"))
            .collect::<std::result::Result<Vec<_>, _>>()?,
        Some(_) => return Err("invalid AGY transcript step".into()),
    };
    let tool_calls = step_tool_calls(obj)?;
    let mut omitted_fields: Vec<String> = obj
        .keys()
        .filter(|k| {
            !matches!(
                k.as_str(),
                "step_index"
                    | "type"
                    | "status"
                    | "source"
                    | "created_at"
                    | "model"
                    | "input_tokens"
                    | "output_tokens"
                    | "cache_read_tokens"
                    | "error"
                    | "truncated_fields"
                    | "tool_calls"
            )
        })
        .cloned()
        .collect();
    omitted_fields.sort();
    let step = json!({
        "step": obj.get("step_index").and_then(Value::as_u64),
        "type": obj.get("type").and_then(Value::as_str),
        "status": obj.get("status").and_then(Value::as_str),
        "source": obj.get("source").and_then(Value::as_str),
        "created_at": obj.get("created_at").and_then(Value::as_str),
        "model": validate_opt_str(obj.get("model"), "model")?,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "cache_read_tokens": cache_read_tokens,
        "error": error,
        "truncated_fields": truncated_fields,
        "tool_calls": tool_calls,
        "omitted_fields": omitted_fields,
    });
    if !STEP.accepts(&step) {
        return Err("invalid AGY transcript step".into());
    }
    Ok(step)
}

pub(super) fn read_last_steps_with_total(
    logs_dir: &Path,
    limit: usize,
) -> Result<(VecDeque<Value>, u64)> {
    let file_reader = reader(&logs_dir.join("transcript.jsonl"))?;
    if file_reader.get_ref().metadata()?.len() > MAX_ACTIVITY_BYTES {
        return Err("oversized AGY transcript.jsonl".into());
    }
    let mut steps = VecDeque::with_capacity(limit);
    let mut total_steps: u64 = 0;
    records_bounded(file_reader, MAX_ACTIVITY_LINES, |v| {
        let step = parse_step(&v)?;
        total_steps += 1;
        if steps.len() == limit {
            steps.pop_front();
        }
        steps.push_back(step);
        Ok(())
    })?;
    Ok((steps, total_steps))
}

pub(super) fn read_last_steps(logs_dir: &Path, limit: usize) -> Result<VecDeque<Value>> {
    read_last_steps_with_total(logs_dir, limit).map(|(steps, _)| steps)
}

fn activity(m: &ArgMatches) -> Result<Output> {
    let limit = parse_limit(m)?;
    let child = id(m, "child")?;
    let (brain, parent) = inspect(m)?;
    child_info(&directory(&parent, &["subagents"])?, child)?;
    let logs = directory(&brain, &[child, ".system_generated", "logs"])?;
    let (steps, total_steps) = read_last_steps_with_total(&logs, limit)?;
    let omitted_steps = total_steps.saturating_sub(steps.len() as u64);
    let truncated = omitted_steps > 0;
    Ok(Output::Json(json!({
        "parent": id(m, "parent")?,
        "child": child,
        "limit": limit,
        "total_steps": total_steps,
        "omitted_steps": omitted_steps,
        "truncated": truncated,
        "truncation_reason": truncated.then_some("tail_limit"),
        "steps": steps,
    })))
}

fn project_event(root: &str, v: &Value) -> Result<Option<Value>> {
    if v["rootConversationId"] != root || v["conversationId"] == root {
        return Ok(None);
    }
    let child = v["conversationId"]
        .as_str()
        .filter(|s| super::valid_id(s))
        .ok_or("invalid child ID")?;
    let name = match v["hookEventName"].as_str() {
        Some(name @ ("SessionStart" | "PreInvocation" | "PostInvocation" | "Stop")) => name,
        _ => return Ok(None),
    };
    let event = json!({
        "root": root,
        "child": child,
        "event": name,
        "model": v["modelName"].as_str(),
        "invocation": v["invocationNum"].as_u64(),
        "fully_idle": v["fullyIdle"].as_bool(),
    });
    if !EVENT.accepts(&event) {
        return Err("invalid AGY lifecycle event".into());
    }
    Ok(Some(event))
}

fn events(m: &ArgMatches) -> Result<Output> {
    let root = id(m, "root")?;
    let mut out = io::stdout().lock();
    records(io::stdin().lock(), |v| {
        if let Some(event) = project_event(root, &v)? {
            writeln!(
                out,
                "{}",
                json!({"meta":{"harness":"antigravity","namespace":"hooks","binding":"subagents.events","implementation":"agy-hook-input","outcome":"observed"},"result":event})
            )?;
            out.flush()?;
        }
        Ok(())
    })?;
    Ok(Output::Streamed)
}

#[cfg(test)]
mod tests {
    use super::*;
    const ROOT: &str = "12345678-abcd-4567-89ab-000000000001";
    const CHILD_ID: &str = "12345678-abcd-4567-89ab-000000000002";

    #[test]
    fn only_descendant_lifecycle_records_pass() {
        let mut v = json!({"rootConversationId":ROOT, "conversationId":CHILD_ID,"hookEventName":"Stop","fullyIdle":false,"lastUserInput":"private"});
        let event = project_event(ROOT, &v).unwrap().unwrap();
        assert_eq!(event["fully_idle"], false);
        assert!(event.get("lastUserInput").is_none());
        assert!(project_event(CHILD_ID, &v).unwrap().is_none());
        v["hookEventName"] = json!("PreToolUse");
        assert!(project_event(ROOT, &v).unwrap().is_none());
        v["hookEventName"] = json!("SessionStart");
        v["conversationId"] = json!(ROOT);
        assert!(project_event(ROOT, &v).unwrap().is_none());
        v["conversationId"] = json!("../../invalid");
        assert!(project_event(ROOT, &v).is_err());
    }

    #[test]
    fn malformed_or_oversized_input_fails() {
        let mut n = 0;
        assert!(
            records(&b"{}\n{bad"[..], |_| {
                n += 1;
                Ok(())
            })
            .is_err()
        );
        assert_eq!(n, 1);
        assert!(records(&vec![b' '; LIMIT as usize + 1][..], |_| Ok(())).is_err());
    }

    #[test]
    fn child_descriptors_reject_mismatch_and_symlinks() {
        use std::os::unix::fs::symlink;
        let temp = std::env::temp_dir().join(format!("harnctl-child-{}", std::process::id()));
        fs::create_dir(&temp).unwrap();
        let path = temp.join(format!("{CHILD_ID}.json"));
        fs::write(
            &path,
            json!({"conversationId":ROOT,"state":"SUBAGENT_STATE_ALIVE"}).to_string(),
        )
        .unwrap();
        assert!(child_info(&temp, CHILD_ID).is_err());
        symlink(&path, temp.join(format!("{ROOT}.json"))).unwrap();
        assert!(child_info(&temp, ROOT).is_err());
        symlink(&temp, temp.join("subagents")).unwrap();
        assert!(directory(&temp, &["subagents"]).is_err());
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn child_descriptors_preserve_metadata_and_disclose_unsafe_omissions() {
        let temp =
            std::env::temp_dir().join(format!("harnctl-child-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir(&temp).unwrap();
        let path = temp.join(format!("{CHILD_ID}.json"));

        fs::write(
            &path,
            json!({
                "conversationId": CHILD_ID,
                "subagentDescriptor": {"typeName": "self", "role": "Direct Child"},
                "state": "SUBAGENT_STATE_ALIVE",
                "spawnStepIndex": 2,
                "workspaceUris": ["file:///tmp/project", "file:///tmp/home"]
            })
            .to_string(),
        )
        .unwrap();
        let full = child_info(&temp, CHILD_ID).unwrap();
        assert_eq!(full["id"], CHILD_ID);
        assert_eq!(full["registry_state"], "SUBAGENT_STATE_ALIVE");
        assert_eq!(full["spawn_step"], 2);
        assert_eq!(
            full["descriptor"],
            json!({"type_name": "self", "role": "Direct Child"})
        );
        assert_eq!(
            full["workspace_uris"],
            json!(["file:///tmp/project", "file:///tmp/home"])
        );
        assert_eq!(full["omitted_fields"], json!([]));

        fs::write(
            &path,
            json!({
                "conversationId": CHILD_ID,
                "subagentDescriptor": {"typeName": "self", "role": "Worker", "secretPrompt": "HIDDEN"},
                "state": "SUBAGENT_STATE_ALIVE",
                "workspaceUris": ["https://user:secret@example.com/repo"],
                "lastUserInput": "SECRET"
            })
            .to_string(),
        )
        .unwrap();
        let redacted = child_info(&temp, CHILD_ID).unwrap();
        let serialized = redacted.to_string();
        assert!(!serialized.contains("HIDDEN") && !serialized.contains("SECRET"));
        assert!(redacted["workspace_uris"].is_null());
        assert_eq!(
            redacted["omitted_fields"],
            json!(["lastUserInput", "subagentDescriptor.secretPrompt", "workspaceUris"])
        );

        for bad in [
            json!({"conversationId": CHILD_ID, "state": "SUBAGENT_STATE_ALIVE", "spawnStepIndex": "bad"}),
            json!({"conversationId": CHILD_ID, "state": "SUBAGENT_STATE_ALIVE", "spawnStepIndex": -1}),
            json!({"conversationId": CHILD_ID, "state": "SUBAGENT_STATE_ALIVE", "subagentDescriptor": "bad"}),
            json!({"conversationId": CHILD_ID, "state": "SUBAGENT_STATE_ALIVE", "workspaceUris": [123]}),
            json!({"conversationId": CHILD_ID, "state": ""}),
        ] {
            fs::write(&path, bad.to_string()).unwrap();
            assert!(child_info(&temp, CHILD_ID).is_err(), "expected error for {bad}");
        }

        fs::remove_dir_all(temp).unwrap();
    }
}
