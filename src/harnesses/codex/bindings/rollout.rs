//! Read-only inspection of persisted Codex rollout metadata and event logs.

use crate::core::{Binding, Implementation, Mechanism, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, NeutralWorkdir, codex_stdio_command,
};
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const MAX_HEADER_LINE_BYTES: usize = 1024 * 1024;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINES: usize = 50_000;
const DEFAULT_EVENTS_LIMIT: usize = 500;
const MAX_EVENTS_LIMIT: usize = 2_000;

const RECORD_KINDS: [&str; 11] = [
    "session_meta",
    "agent_message",
    "message",
    "tool",
    "lifecycle",
    "context",
    "usage",
    "inter_agent_metadata",
    "reasoning",
    "response_item",
    "excluded",
];

const IDENTITY_RESPONSE_SHAPE: Shape =
    Shape::Object(&[("thread_id", Shape::String), ("file", Shape::String)]);

const THREAD_SUMMARY_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("parent_thread_id", Shape::Nullable(&Shape::String)),
    ("session_id", Shape::Nullable(&Shape::String)),
    ("cwd", Shape::String),
    ("source", Shape::Any),
    ("agent_nickname", Shape::Nullable(&Shape::String)),
    ("agent_role", Shape::Nullable(&Shape::String)),
    ("agent_path", Shape::Nullable(&Shape::String)),
    ("multi_agent_version", Shape::Nullable(&Shape::String)),
    ("cli_version", Shape::Nullable(&Shape::String)),
    ("model_provider", Shape::Nullable(&Shape::String)),
    ("history_mode", Shape::Nullable(&Shape::String)),
    ("status", Shape::Any),
]);

const EVENT_RECORD_SHAPE: Shape = Shape::Object(&[
    ("line_index", Shape::Integer),
    ("ordinal", Shape::Nullable(&Shape::Integer)),
    ("timestamp", Shape::Nullable(&Shape::String)),
    ("record_type", Shape::String),
    ("event_kind", Shape::Nullable(&Shape::String)),
    ("category", Shape::String),
    ("turn_id", Shape::Nullable(&Shape::String)),
    ("item_id", Shape::Nullable(&Shape::String)),
    ("role", Shape::Nullable(&Shape::String)),
    ("excluded", Shape::Boolean),
    ("exclusion_reasons", Shape::Array(&Shape::String)),
    ("omitted_fields", Shape::Array(&Shape::String)),
    ("extra_fields", Shape::Nullable(&Shape::Any)),
    ("data", Shape::Nullable(&Shape::Any)),
]);

const EVENTS_RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("source", Shape::String),
    ("project", Shape::String),
    ("thread_id", Shape::String),
    ("parent_thread_id", Shape::Nullable(&Shape::String)),
    ("rollout_path", Shape::String),
    ("thread", THREAD_SUMMARY_SHAPE),
    (
        "filters",
        Shape::Object(&[
            ("turn_id", Shape::Nullable(&Shape::String)),
            ("kinds", Shape::Nullable(&Shape::Array(&Shape::String))),
        ]),
    ),
    (
        "bounds",
        Shape::Object(&[
            ("limit", Shape::Integer),
            ("max_file_bytes", Shape::Integer),
            ("max_line_bytes", Shape::Integer),
            ("max_lines", Shape::Integer),
        ]),
    ),
    (
        "exclusions",
        Shape::Object(&[
            ("protected_categories", Shape::Array(&Shape::String)),
            ("stripped_internal_wrappers", Shape::Array(&Shape::String)),
            ("excluded_record_count", Shape::Integer),
            ("redacted_field_record_count", Shape::Integer),
            ("by_reason", Shape::Any),
            ("scanned_excluded_record_count", Shape::Integer),
            ("scanned_redacted_field_record_count", Shape::Integer),
            ("scanned_by_reason", Shape::Any),
        ]),
    ),
    ("records", Shape::Array(&EVENT_RECORD_SHAPE)),
    ("record_count", Shape::Integer),
    ("total_lines_scanned", Shape::Integer),
    ("truncated", Shape::Boolean),
    ("truncation_reason", Shape::Nullable(&Shape::String)),
    ("next_cursor", Shape::Nullable(&Shape::String)),
]);

fn identity_arguments() -> Vec<Arg> {
    vec![option("file", "PATH").required(true)]
}

fn events_arguments() -> Vec<Arg> {
    vec![
        option("project", "DIR").required(true),
        option("parent", "PARENT_THREAD_ID"),
        option("turn", "TURN_ID"),
        option("kind", "KIND")
            .action(ArgAction::Append)
            .value_parser(RECORD_KINDS),
        option("cursor", "CURSOR"),
        option("limit", "COUNT"),
        super::frame_limit_arg(),
        positional("THREAD_ID"),
    ]
}

pub const IDENTITY: Binding = Binding::new(
    "session.rollout.identity",
    "Read the persisted thread ID from rollout metadata",
    "<CODEX_HOME>/sessions/**/rollout-*.jsonl · session_meta.payload.id",
    &Implementation {
        id: "rollout-file",
        mechanism: Mechanism::Filesystem,
        custom: false,
        target: Target::Library(read_identity),
    },
)
.bind(Contract::read(
    "rollout session identity",
    identity_arguments,
    IDENTITY_RESPONSE_SHAPE,
));

pub const EVENTS: Binding = Binding::new(
    "session.rollout.events",
    "Read bounded chronological persisted rollout records for a project-scoped root or parent-verified child thread, recovering inter-agent messages, roles, IDs, lifecycle events, and tool records with explicit protected-content exclusions",
    "<CODEX_HOME>/sessions/**/rollout-*.jsonl · <CODEX_HOME>/archived_sessions/rollout-*.jsonl · RolloutLine",
    &Implementation {
        id: "rollout-file",
        mechanism: Mechanism::Filesystem,
        custom: false,
        target: Target::Library(read_events),
    },
)
.bind(Contract::read(
    "rollout session events",
    events_arguments,
    EVENTS_RESPONSE_SHAPE,
));

pub const BINDINGS: &[Binding] = &[IDENTITY, EVENTS];

#[derive(Debug, Clone, PartialEq, Eq)]
struct EventsQuery {
    project: PathBuf,
    thread_id: String,
    parent_id: Option<String>,
    turn_id: Option<String>,
    kinds: Option<Vec<String>>,
    start_line: usize,
    limit: usize,
}

#[derive(Debug, Clone)]
struct VerifiedThread {
    rollout_path: PathBuf,
    thread_obj: Map<String, Value>,
}

fn read_identity(matches: &ArgMatches) -> Result<Output> {
    let file_arg = matches
        .get_one::<String>("file")
        .ok_or("missing --file PATH")?;
    let path = Path::new(file_arg);
    let thread_id = extract_rollout_thread_id(path)?;
    Ok(Output::Json(json!({
        "thread_id": thread_id,
        "file": path.display().to_string(),
    })))
}

fn extract_rollout_thread_id(path: &Path) -> Result<String> {
    if !path.symlink_metadata()?.is_file() {
        return Err("expected regular rollout file".into());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err("expected regular rollout file".into());
    }
    read_header(BufReader::new(file))
}

fn read_header(reader: impl BufRead) -> Result<String> {
    let mut line = String::new();
    reader
        .take((MAX_HEADER_LINE_BYTES + 1) as u64)
        .read_line(&mut line)?;
    if line.len() > MAX_HEADER_LINE_BYTES {
        return Err("rollout metadata line exceeds bounded size".into());
    }
    let record: Value = serde_json::from_str(&line)?;
    if record["type"] != "session_meta" {
        return Err("expected session_meta as the first rollout record".into());
    }
    let id = record["payload"]["id"]
        .as_str()
        .filter(|id| super::is_uuid(id))
        .ok_or("missing or invalid session_meta thread ID")?;
    Ok(id.to_owned())
}

fn read_events(matches: &ArgMatches) -> Result<Output> {
    let query = parse_events_query(matches)?;
    let workdir = NeutralWorkdir::new()?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(workdir.path());
    let config = super::with_frame_limit(matches, Config::default())?;
    let response = read_events_with_command(cmd, config, &query)?;
    Ok(Output::Json(response))
}

fn read_events_with_command(
    command: Command,
    config: Config,
    query: &EventsQuery,
) -> Result<Value> {
    let verified = verify_thread_and_resolve_rollout(command, config, query)?;
    read_verified_rollout_file(&verified, query)
}

fn verify_thread_and_resolve_rollout(
    command: Command,
    config: Config,
    query: &EventsQuery,
) -> Result<VerifiedThread> {
    let mut client = AppServerClient::connect(command, config)?;
    let result = (|| -> Result<VerifiedThread> {
        let init_home = client.initialize_response().codex_home.clone();
        if let Some(parent_id) = &query.parent_id {
            let parent_raw = client.request_raw(
                "thread/read",
                Some(json!({
                    "threadId": parent_id,
                    "includeTurns": false,
                })),
            )?;
            validate_thread_object(&parent_raw, parent_id, &query.project, "parent thread")?;
        }
        let thread_raw = client.request_raw(
            "thread/read",
            Some(json!({
                "threadId": query.thread_id,
                "includeTurns": false,
            })),
        )?;
        let thread_obj = validate_thread_object(
            &thread_raw,
            &query.thread_id,
            &query.project,
            "target thread",
        )?;
        if let Some(parent_id) = &query.parent_id {
            validate_child_parentage(&thread_obj, parent_id)?;
        }
        let raw_rollout = thread_obj
            .get("path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("verified thread has no persisted rollout file")?;
        let rollout_path = resolve_scoped_rollout_path(
            &init_home,
            raw_rollout,
            &query.thread_id,
            current_uid(),
        )?;
        Ok(VerifiedThread {
            rollout_path,
            thread_obj,
        })
    })();
    let shutdown_res = client.shutdown();
    let verified = result?;
    shutdown_res?;
    Ok(verified)
}

fn parse_events_query(matches: &ArgMatches) -> Result<EventsQuery> {
    let project = parse_project(matches)?;
    let thread_id = parse_uuid_arg(matches.get_one::<String>("THREAD_ID"), "THREAD_ID")?;
    let parent_id = matches
        .get_one::<String>("parent")
        .map(|raw| parse_uuid_arg(Some(raw), "--parent"))
        .transpose()?;
    if parent_id.as_deref() == Some(thread_id.as_str()) {
        return Err("--parent must differ from target THREAD_ID".into());
    }
    let turn_id = matches
        .get_one::<String>("turn")
        .map(|raw| parse_opaque_token(raw, "--turn"))
        .transpose()?;
    let kinds = matches
        .get_many::<String>("kind")
        .map(|vals| vals.cloned().collect::<Vec<_>>())
        .filter(|v| !v.is_empty());
    let start_line = match matches.get_one::<String>("cursor") {
        None => 0,
        Some(raw) => parse_line_cursor(raw)?,
    };
    let limit = match matches.get_one::<String>("limit") {
        None => DEFAULT_EVENTS_LIMIT,
        Some(raw) => {
            let parsed: usize = raw
                .parse()
                .map_err(|_| "expected positive integer for --limit")?;
            if parsed == 0 || parsed > MAX_EVENTS_LIMIT {
                return Err(
                    format!("--limit must be between 1 and {MAX_EVENTS_LIMIT}").into(),
                );
            }
            parsed
        }
    };
    Ok(EventsQuery {
        project,
        thread_id,
        parent_id,
        turn_id,
        kinds,
        start_line,
        limit,
    })
}

fn parse_project(matches: &ArgMatches) -> Result<PathBuf> {
    let raw = matches
        .get_one::<String>("project")
        .ok_or("missing --project directory")?;
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err("expected valid --project directory".into());
    }
    let canonical = Path::new(raw)
        .canonicalize()
        .map_err(|_| "project directory does not exist or cannot be resolved")?;
    if !canonical.is_dir() {
        return Err("expected --project to be a directory".into());
    }
    if canonical.to_str().is_none() {
        return Err("expected UTF-8 --project path".into());
    }
    Ok(canonical)
}

fn valid_lowercase_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !(b.is_ascii_digit() || matches!(b, b'a'..=b'f')) {
            return false;
        }
    }
    true
}

fn parse_uuid_arg(raw: Option<&String>, label: &str) -> Result<String> {
    let id = raw.ok_or_else(|| format!("missing {label}"))?;
    if !valid_lowercase_uuid(id) {
        return Err(format!("expected exact lowercase UUID for {label}").into());
    }
    Ok(id.clone())
}

fn parse_opaque_token(raw: &str, flag_name: &str) -> Result<String> {
    if raw.is_empty() || raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err(format!("expected non-empty {flag_name} without control characters").into());
    }
    Ok(raw.to_owned())
}

fn parse_line_cursor(raw: &str) -> Result<usize> {
    let num = raw
        .strip_prefix("line:")
        .ok_or("invalid --cursor: expected `line:<LINE_INDEX>`")?;
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid --cursor: expected `line:<LINE_INDEX>`".into());
    }
    num.parse::<usize>()
        .map_err(|_| "invalid --cursor line index".into())
}

fn same_project(expected_canonical: &Path, recorded_cwd: &str) -> bool {
    if recorded_cwd.is_empty() {
        return false;
    }
    let recorded = Path::new(recorded_cwd);
    if !recorded.is_absolute() {
        return false;
    }
    let resolved = recorded
        .canonicalize()
        .unwrap_or_else(|_| recorded.to_path_buf());
    resolved == expected_canonical
}

fn validate_thread_object(
    response: &Value,
    expected_thread_id: &str,
    expected_project: &Path,
    label: &str,
) -> Result<Map<String, Value>> {
    let thread = response
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("app-server thread/read response missing `thread` object for {label}"))?;
    let actual_id = thread
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("app-server thread/read response missing `thread.id` for {label}"))?;
    if actual_id != expected_thread_id {
        return Err(format!("app-server returned a mismatched thread ID for {label}").into());
    }
    let cwd = thread
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("app-server thread/read response missing `thread.cwd` for {label}"))?;
    if !same_project(expected_project, cwd) {
        return Err(format!("{label} does not belong to the requested project").into());
    }
    Ok(thread.clone())
}

fn validate_child_parentage(thread: &Map<String, Value>, expected_parent_id: &str) -> Result<()> {
    let parent_id = thread
        .get("parentThreadId")
        .and_then(Value::as_str)
        .ok_or("target thread does not belong to the requested parent")?;
    if parent_id != expected_parent_id {
        return Err("target thread does not belong to the requested parent".into());
    }
    let subagent = thread
        .get("source")
        .and_then(Value::as_object)
        .and_then(|s| s.get("subAgent"))
        .ok_or("target thread source is missing subAgent parentage")?;
    if let Some(spawn) = subagent.as_object().and_then(|s| s.get("thread_spawn")) {
        let spawn_parent = spawn
            .as_object()
            .and_then(|obj| obj.get("parent_thread_id"))
            .and_then(Value::as_str)
            .ok_or("target thread subAgent thread_spawn source missing parent_thread_id")?;
        if spawn_parent != expected_parent_id {
            return Err("target thread subAgent source parent does not match parentThreadId".into());
        }
    }
    Ok(())
}

fn current_uid() -> u32 {
    // SAFETY: geteuid takes no arguments and has no preconditions.
    unsafe { libc::geteuid() }
}

fn resolve_scoped_rollout_path(
    trusted_codex_home_raw: &str,
    verified_rollout_raw: &str,
    expected_thread_id: &str,
    expected_uid: u32,
) -> Result<PathBuf> {
    if trusted_codex_home_raw.trim().is_empty()
        || trusted_codex_home_raw.chars().any(char::is_control)
    {
        return Err("app-server reported invalid codexHome".into());
    }
    let raw_home = Path::new(trusted_codex_home_raw);
    if !raw_home.is_absolute() {
        return Err("app-server reported non-absolute codexHome".into());
    }
    let canonical_home = raw_home
        .canonicalize()
        .map_err(|_| "trusted codexHome does not exist")?;
    let home_meta = fs::symlink_metadata(&canonical_home)
        .map_err(|_| "cannot inspect trusted codexHome")?;
    if !home_meta.is_dir() || home_meta.uid() != expected_uid {
        return Err("trusted codexHome must be a directory owned by the current user".into());
    }

    if verified_rollout_raw.trim().is_empty()
        || verified_rollout_raw.chars().any(char::is_control)
    {
        return Err("verified thread reported invalid rollout path".into());
    }
    let rollout = Path::new(verified_rollout_raw);
    if !rollout.is_absolute() {
        return Err("verified thread rollout path must be absolute".into());
    }
    if rollout
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("verified thread rollout path must not contain parent traversal".into());
    }

    let rel = rollout
        .strip_prefix(&canonical_home)
        .or_else(|_| rollout.strip_prefix(raw_home))
        .map_err(|_| "verified thread rollout path is outside trusted Codex home")?;

    let mut comps = rel.components();
    let Some(Component::Normal(root_bucket)) = comps.next() else {
        return Err("verified thread rollout path is missing rollout root directory".into());
    };
    let bucket_str = root_bucket
        .to_str()
        .ok_or("non-UTF-8 rollout directory name")?;
    if bucket_str != "sessions" && bucket_str != "archived_sessions" {
        return Err("verified thread rollout path must live under sessions or archived_sessions".into());
    }

    let mut rel_parts: Vec<&std::ffi::OsStr> = vec![root_bucket];
    for comp in comps {
        match comp {
            Component::Normal(part) => rel_parts.push(part),
            _ => return Err("invalid component in verified thread rollout path".into()),
        }
    }
    if rel_parts.len() < 2 {
        return Err("verified thread rollout path must reference a file".into());
    }

    let file_name = rel_parts
        .last()
        .and_then(|s| s.to_str())
        .ok_or("non-UTF-8 rollout file name")?;
    let expected_suffix = format!("-{expected_thread_id}.jsonl");
    if !file_name.starts_with("rollout-") || !file_name.ends_with(&expected_suffix) {
        return Err("verified thread rollout filename does not match expected thread ID".into());
    }

    let mut cur = canonical_home;
    for dir_part in &rel_parts[..rel_parts.len() - 1] {
        cur.push(dir_part);
        let meta = fs::symlink_metadata(&cur)
            .map_err(|_| "rollout parent directory does not exist")?;
        if meta.file_type().is_symlink() {
            return Err("refusing symlinked rollout directory".into());
        }
        if !meta.is_dir() {
            return Err("expected directory in rollout store".into());
        }
        if meta.uid() != expected_uid {
            return Err("rollout directory must be owned by the current user".into());
        }
    }

    cur.push(rel_parts[rel_parts.len() - 1]);
    let file_meta =
        fs::symlink_metadata(&cur).map_err(|_| "verified rollout file does not exist")?;
    if file_meta.file_type().is_symlink() {
        return Err("refusing symlinked rollout file".into());
    }
    if !file_meta.file_type().is_file() {
        return Err("rollout path is not a regular file".into());
    }
    if file_meta.uid() != expected_uid {
        return Err("rollout file must be owned by the current user".into());
    }
    Ok(cur)
}

fn open_regular_rollout_nofollow(path: &Path, expected_uid: u32) -> Result<(File, u64)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| "failed to open verified rollout file")?;
    let meta = file
        .metadata()
        .map_err(|_| "failed to stat opened rollout file")?;
    if !meta.file_type().is_file() {
        return Err("opened rollout path is not a regular file".into());
    }
    if meta.uid() != expected_uid {
        return Err("rollout file must be owned by the current user".into());
    }
    Ok((file, meta.len()))
}

fn read_verified_rollout_file(verified: &VerifiedThread, query: &EventsQuery) -> Result<Value> {
    read_rollout_file_with_bounds(
        &verified.rollout_path,
        &verified.thread_obj,
        query,
        MAX_FILE_BYTES,
        MAX_LINES,
        MAX_LINE_BYTES,
    )
}

fn tally_exclusions(
    projected: &Value,
    excluded_count: &mut usize,
    redacted_count: &mut usize,
    by_reason: &mut BTreeMap<String, usize>,
) {
    if projected["excluded"].as_bool() == Some(true) {
        *excluded_count += 1;
    } else if projected["omitted_fields"]
        .as_array()
        .is_some_and(|arr| !arr.is_empty())
    {
        *redacted_count += 1;
    }
    if let Some(reasons) = projected["exclusion_reasons"].as_array() {
        for r in reasons {
            if let Some(s) = r.as_str() {
                *by_reason.entry(s.to_owned()).or_insert(0) += 1;
            }
        }
    }
}

fn read_rollout_file_with_bounds(
    rollout_path: &Path,
    thread_obj: &Map<String, Value>,
    query: &EventsQuery,
    max_file_bytes: u64,
    max_lines: usize,
    max_line_bytes: usize,
) -> Result<Value> {
    if query.start_line >= max_lines {
        return Err(format!(
            "--cursor line:{} exceeds max_lines bound ({max_lines})",
            query.start_line
        )
        .into());
    }
    let (file, file_len) = open_regular_rollout_nofollow(rollout_path, current_uid())?;
    let capped_bytes = file_len.min(max_file_bytes);
    let file_exceeds_byte_cap = file_len > max_file_bytes;
    let mut reader = BufReader::new(file.take(capped_bytes));
    let mut buf = Vec::new();
    let mut bytes_consumed: u64 = 0;
    let mut line_index = 0usize;
    let mut header_checked = false;
    let mut session_meta_payload: Option<Map<String, Value>> = None;
    let mut pending_trigger_turn: Option<bool> = None;

    let mut records: Vec<Value> = Vec::new();
    let mut excluded_record_count = 0usize;
    let mut redacted_field_record_count = 0usize;
    let mut by_reason: BTreeMap<String, usize> = BTreeMap::new();
    let mut scanned_excluded_record_count = 0usize;
    let mut scanned_redacted_field_record_count = 0usize;
    let mut scanned_by_reason: BTreeMap<String, usize> = BTreeMap::new();
    let mut truncated = false;
    let mut truncation_reason: Option<&str> = None;
    let mut next_cursor: Option<String> = None;
    let mut total_lines_scanned = 0usize;

    loop {
        if line_index >= max_lines {
            buf.clear();
            let probe = reader
                .by_ref()
                .take(1)
                .read_until(b'\n', &mut buf)
                .map_err(|_| "failed to read rollout line")?;
            if probe > 0 || file_exceeds_byte_cap {
                truncated = true;
                truncation_reason = Some("max_lines");
                next_cursor = None;
            }
            break;
        }

        buf.clear();
        let bytes = reader
            .by_ref()
            .take(max_line_bytes as u64 + 1)
            .read_until(b'\n', &mut buf)
            .map_err(|_| "failed to read rollout line")?;
        if bytes == 0 {
            if file_exceeds_byte_cap && bytes_consumed >= max_file_bytes {
                if line_index <= query.start_line {
                    return Err("requested --cursor exceeds max_file_bytes bound".into());
                }
                truncated = true;
                truncation_reason = Some("max_file_bytes");
                next_cursor = None;
            }
            break;
        }
        bytes_consumed += bytes as u64;

        if buf.len() > max_line_bytes {
            return Err("rollout line exceeded size limit".into());
        }
        if file_exceeds_byte_cap && bytes_consumed >= max_file_bytes && !buf.ends_with(b"\n") {
            if line_index <= query.start_line {
                return Err("requested --cursor exceeds max_file_bytes bound".into());
            }
            truncated = true;
            truncation_reason = Some("max_file_bytes");
            next_cursor = None;
            break;
        }

        let trimmed = std::str::from_utf8(&buf)
            .map_err(|_| "rollout contains invalid UTF-8")?
            .trim();
        if trimmed.is_empty() {
            if !header_checked {
                return Err("expected session_meta as the first rollout record".into());
            }
            line_index += 1;
            continue;
        }

        let val: Value =
            serde_json::from_str(trimmed).map_err(|_| "rollout contains invalid JSON")?;
        let obj = val
            .as_object()
            .ok_or("rollout line is not a JSON object")?;

        if !header_checked {
            session_meta_payload = Some(verify_session_meta_header(obj, query)?);
            header_checked = true;
        }

        let projected = project_rollout_record(line_index, obj, &mut pending_trigger_turn)?;
        let matches_turn = match &query.turn_id {
            None => true,
            Some(expected_turn) => projected["turn_id"].as_str() == Some(expected_turn.as_str()),
        };
        let matches_kind = match &query.kinds {
            None => true,
            Some(allowed) => projected["category"]
                .as_str()
                .is_some_and(|cat| allowed.iter().any(|k| k == cat)),
        };

        if line_index >= query.start_line && matches_turn && matches_kind {
            if records.len() >= query.limit {
                truncated = true;
                truncation_reason = Some("limit");
                next_cursor = Some(format!("line:{line_index}"));
                break;
            }
            tally_exclusions(
                &projected,
                &mut excluded_record_count,
                &mut redacted_field_record_count,
                &mut by_reason,
            );
            records.push(projected.clone());
        }

        tally_exclusions(
            &projected,
            &mut scanned_excluded_record_count,
            &mut scanned_redacted_field_record_count,
            &mut scanned_by_reason,
        );
        total_lines_scanned += 1;
        line_index += 1;
    }

    if !header_checked {
        return Err("rollout file is empty; expected session_meta header".into());
    }

    let meta_ref = session_meta_payload.as_ref();
    let thread_summary = build_thread_summary(thread_obj, meta_ref);
    let project_str = query
        .project
        .to_str()
        .ok_or("expected UTF-8 --project path")?;
    let rollout_path_str = rollout_path
        .to_str()
        .ok_or("expected UTF-8 rollout path")?;

    Ok(json!({
        "source": "rollout",
        "project": project_str,
        "thread_id": query.thread_id,
        "parent_thread_id": query.parent_id.clone().or_else(|| {
            thread_summary["parent_thread_id"]
                .as_str()
                .map(str::to_owned)
        }),
        "rollout_path": rollout_path_str,
        "thread": thread_summary,
        "filters": {
            "turn_id": query.turn_id,
            "kinds": query.kinds,
        },
        "bounds": {
            "limit": query.limit,
            "max_file_bytes": max_file_bytes,
            "max_line_bytes": max_line_bytes,
            "max_lines": max_lines,
        },
        "exclusions": {
            "protected_categories": [
                "internal_prompt",
                "environment_snapshot",
                "raw_reasoning",
                "sensitive_key",
                "unrecognized_record",
                "internal_wrapper",
            ],
            "stripped_internal_wrappers": [
                "internal_chat_message_metadata_passthrough",
            ],
            "excluded_record_count": excluded_record_count,
            "redacted_field_record_count": redacted_field_record_count,
            "by_reason": by_reason,
            "scanned_excluded_record_count": scanned_excluded_record_count,
            "scanned_redacted_field_record_count": scanned_redacted_field_record_count,
            "scanned_by_reason": scanned_by_reason,
        },
        "record_count": records.len(),
        "records": records,
        "total_lines_scanned": total_lines_scanned,
        "truncated": truncated,
        "truncation_reason": truncation_reason,
        "next_cursor": next_cursor,
    }))
}

fn verify_session_meta_header(
    obj: &Map<String, Value>,
    query: &EventsQuery,
) -> Result<Map<String, Value>> {
    if obj.get("type").and_then(Value::as_str) != Some("session_meta") {
        return Err("expected session_meta as the first rollout record".into());
    }
    let payload = obj
        .get("payload")
        .and_then(Value::as_object)
        .ok_or("session_meta record missing payload object")?;
    let id = payload
        .get("id")
        .and_then(Value::as_str)
        .ok_or("session_meta missing payload.id")?;
    if id != query.thread_id {
        return Err("rollout session_meta thread ID does not match verified thread".into());
    }
    if let Some(cwd) = payload.get("cwd").and_then(Value::as_str)
        && !same_project(&query.project, cwd)
    {
        return Err("rollout session_meta cwd does not match requested project".into());
    }
    if let Some(expected_parent) = &query.parent_id {
        let meta_parent = payload.get("parent_thread_id").and_then(Value::as_str);
        let spawn_parent = payload
            .get("source")
            .and_then(Value::as_object)
            .and_then(|s| s.get("subagent").or_else(|| s.get("subAgent")))
            .and_then(Value::as_object)
            .and_then(|s| s.get("thread_spawn"))
            .and_then(Value::as_object)
            .and_then(|ts| ts.get("parent_thread_id"))
            .and_then(Value::as_str);
        if let Some(mp) = meta_parent
            && mp != expected_parent
        {
            return Err("rollout session_meta parent_thread_id does not match --parent".into());
        }
        if let Some(sp) = spawn_parent
            && sp != expected_parent
        {
            return Err("rollout session_meta source parent does not match --parent".into());
        }
        if meta_parent.is_none() && spawn_parent.is_none() {
            return Err("rollout session_meta is missing parent linkage".into());
        }
    }
    Ok(payload.clone())
}

fn build_thread_summary(
    thread_obj: &Map<String, Value>,
    session_meta: Option<&Map<String, Value>>,
) -> Value {
    let str_opt = |m: &Map<String, Value>, key: &str| -> Value {
        m.get(key)
            .and_then(Value::as_str)
            .map(|s| Value::String(s.to_owned()))
            .unwrap_or(Value::Null)
    };
    let meta_str = |key: &str| -> Value {
        session_meta
            .and_then(|m| m.get(key))
            .and_then(Value::as_str)
            .map(|s| Value::String(s.to_owned()))
            .unwrap_or(Value::Null)
    };
    let spawn_agent_path = thread_obj
        .get("source")
        .and_then(Value::as_object)
        .and_then(|s| s.get("subAgent"))
        .and_then(Value::as_object)
        .and_then(|s| s.get("thread_spawn"))
        .and_then(Value::as_object)
        .and_then(|ts| ts.get("agent_path"))
        .and_then(Value::as_str)
        .map(|s| Value::String(s.to_owned()));

    let parent_thread_id = match thread_obj.get("parentThreadId") {
        Some(Value::String(s)) => Value::String(s.clone()),
        _ => meta_str("parent_thread_id"),
    };
    let agent_path = match meta_str("agent_path") {
        Value::String(s) => Value::String(s),
        _ => spawn_agent_path.unwrap_or(Value::Null),
    };

    json!({
        "id": str_opt(thread_obj, "id"),
        "parent_thread_id": parent_thread_id,
        "session_id": meta_str("session_id"),
        "cwd": str_opt(thread_obj, "cwd"),
        "source": thread_obj.get("source").cloned().unwrap_or(Value::Null),
        "agent_nickname": match thread_obj.get("agentNickname") {
            Some(Value::String(s)) => Value::String(s.clone()),
            _ => meta_str("agent_nickname"),
        },
        "agent_role": match thread_obj.get("agentRole") {
            Some(Value::String(s)) => Value::String(s.clone()),
            _ => meta_str("agent_role"),
        },
        "agent_path": agent_path,
        "multi_agent_version": meta_str("multi_agent_version"),
        "cli_version": match thread_obj.get("cliVersion") {
            Some(Value::String(s)) => Value::String(s.clone()),
            _ => meta_str("cli_version"),
        },
        "model_provider": match thread_obj.get("modelProvider") {
            Some(Value::String(s)) => Value::String(s.clone()),
            _ => meta_str("model_provider"),
        },
        "history_mode": match thread_obj.get("historyMode") {
            Some(Value::String(s)) => Value::String(s.clone()),
            _ => meta_str("history_mode"),
        },
        "status": thread_obj.get("status").cloned().unwrap_or(Value::Null),
    })
}

fn push_unique(vec: &mut Vec<String>, item: &str) {
    if !vec.iter().any(|existing| existing == item) {
        vec.push(item.to_owned());
    }
}

fn is_sensitive_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "base_instructions"
            | "baseinstructions"
            | "developer_instructions"
            | "developerinstructions"
            | "user_instructions"
            | "userinstructions"
            | "system_prompt"
            | "systemprompt"
            | "raw_content"
            | "rawcontent"
            | "encrypted_content"
            | "encryptedcontent"
            | "thinking"
            | "thought_signature"
            | "thoughtsignature"
            | "authorization"
            | "api_key"
            | "apikey"
            | "x-api-key"
            | "x_api_key"
            | "access_token"
            | "accesstoken"
            | "refresh_token"
            | "refreshtoken"
            | "id_token"
            | "idtoken"
            | "auth_token"
            | "authtoken"
            | "bearer_token"
            | "bearertoken"
            | "client_secret"
            | "clientsecret"
            | "credentials"
            | "secret"
            | "password"
            | "private_key"
            | "privatekey"
            | "cookie"
            | "set_cookie"
            | "set-cookie"
    )
}

fn sensitive_reason(key: &str) -> &'static str {
    match key.to_ascii_lowercase().as_str() {
        "base_instructions"
        | "baseinstructions"
        | "developer_instructions"
        | "developerinstructions"
        | "user_instructions"
        | "userinstructions"
        | "system_prompt"
        | "systemprompt" => "internal_prompt",
        "raw_content"
        | "rawcontent"
        | "encrypted_content"
        | "encryptedcontent"
        | "thinking"
        | "thought_signature"
        | "thoughtsignature" => "raw_reasoning",
        _ => "sensitive_key",
    }
}

fn sanitize_value_inner(
    value: &Value,
    allow_agent_content_encrypted: bool,
    omitted_fields: &mut Vec<String>,
    exclusion_reasons: &mut Vec<String>,
) -> Value {
    match value {
        Value::Object(map) => {
            let is_agent_encrypted_part = allow_agent_content_encrypted
                && map.get("type").and_then(Value::as_str) == Some("encrypted_content");
            let mut out = Map::new();
            for (k, v) in map {
                if k == "internal_chat_message_metadata_passthrough" {
                    push_unique(omitted_fields, k);
                    push_unique(exclusion_reasons, "internal_wrapper");
                    continue;
                }
                if k == "encrypted_content" && is_agent_encrypted_part {
                    out.insert(
                        k.clone(),
                        sanitize_value_inner(v, false, omitted_fields, exclusion_reasons),
                    );
                    continue;
                }
                if is_sensitive_key(k) {
                    if !v.is_null() {
                        push_unique(omitted_fields, k);
                        push_unique(exclusion_reasons, sensitive_reason(k));
                    } else {
                        out.insert(k.clone(), Value::Null);
                    }
                    continue;
                }
                out.insert(
                    k.clone(),
                    sanitize_value_inner(v, false, omitted_fields, exclusion_reasons),
                );
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| {
                    sanitize_value_inner(
                        v,
                        allow_agent_content_encrypted,
                        omitted_fields,
                        exclusion_reasons,
                    )
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn sanitize_value(
    value: &Value,
    omitted_fields: &mut Vec<String>,
    exclusion_reasons: &mut Vec<String>,
) -> Value {
    sanitize_value_inner(value, false, omitted_fields, exclusion_reasons)
}

fn sanitize_agent_message_payload(
    payload: &Map<String, Value>,
    omitted_fields: &mut Vec<String>,
    exclusion_reasons: &mut Vec<String>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in payload {
        if k == "internal_chat_message_metadata_passthrough" {
            push_unique(omitted_fields, k);
            push_unique(exclusion_reasons, "internal_wrapper");
            continue;
        }
        if is_sensitive_key(k) {
            if !v.is_null() {
                push_unique(omitted_fields, k);
                push_unique(exclusion_reasons, sensitive_reason(k));
            } else {
                out.insert(k.clone(), Value::Null);
            }
            continue;
        }
        let sanitized = sanitize_value_inner(v, k == "content", omitted_fields, exclusion_reasons);
        out.insert(k.clone(), sanitized);
    }
    out
}

fn extract_turn_id(payload: &Map<String, Value>) -> Option<String> {
    if let Some(tid) = payload.get("turn_id").and_then(Value::as_str) {
        return Some(tid.to_owned());
    }
    if let Some(tid) = payload
        .get("turn_attribution")
        .and_then(Value::as_object)
        .and_then(|ta| ta.get("turn_id"))
        .and_then(Value::as_str)
    {
        return Some(tid.to_owned());
    }
    if let Some(tid) = payload
        .get("internal_chat_message_metadata_passthrough")
        .and_then(Value::as_object)
        .and_then(|pt| pt.get("turn_id"))
        .and_then(Value::as_str)
    {
        return Some(tid.to_owned());
    }
    None
}

fn is_environment_snapshot_message(payload: &Map<String, Value>) -> bool {
    if let Some(kinds) = payload
        .get("internal_chat_message_metadata_passthrough")
        .and_then(Value::as_object)
        .and_then(|pt| pt.get("content_item_kinds"))
        .and_then(Value::as_array)
        && !kinds.is_empty()
    {
        return kinds.iter().all(|k| {
            k.as_str().is_some_and(|s| {
                s.starts_with("environments.")
                    || s.starts_with("permissions.")
                    || s.starts_with("host_skills.")
            })
        });
    }
    let Some(content) = payload.get("content").and_then(Value::as_array) else {
        return false;
    };
    if content.is_empty() {
        return false;
    }
    content.iter().all(|part| {
        part.as_object().is_some_and(|obj| {
            obj.get("type").and_then(Value::as_str) == Some("input_text")
                && obj.get("text").and_then(Value::as_str).is_some_and(|text| {
                    let t = text.trim();
                    t.starts_with("<environment_context>") && t.ends_with("</environment_context>")
                })
        })
    })
}

fn build_agent_message_data(
    sanitized_payload: Map<String, Value>,
    trigger_turn: Option<bool>,
) -> Value {
    let mut message_type: Option<String> = None;
    let mut task_name: Option<String> = None;
    let mut sender: Option<String> = None;
    let mut body_parts: Vec<String> = Vec::new();
    let has_content_array = sanitized_payload
        .get("content")
        .and_then(Value::as_array)
        .is_some();

    if let Some(content) = sanitized_payload.get("content").and_then(Value::as_array) {
        for part in content {
            let Some(obj) = part.as_object() else {
                continue;
            };
            match obj.get("type").and_then(Value::as_str) {
                Some("input_text" | "output_text" | "text") => {
                    if let Some(text) = obj.get("text").and_then(Value::as_str) {
                        if let Some((header, rest)) = text.split_once("Payload:\n") {
                            for line in header.lines() {
                                if let Some(v) = line.strip_prefix("Message Type:") {
                                    message_type = Some(v.trim().to_owned());
                                } else if let Some(v) = line.strip_prefix("Task name:") {
                                    task_name = Some(v.trim().to_owned());
                                } else if let Some(v) = line.strip_prefix("Sender:") {
                                    sender = Some(v.trim().to_owned());
                                }
                            }
                            if !rest.is_empty() {
                                body_parts.push(rest.to_owned());
                            }
                        } else if !text.is_empty() {
                            body_parts.push(text.to_owned());
                        }
                    }
                }
                Some("encrypted_content") => {
                    if let Some(enc) = obj.get("encrypted_content").and_then(Value::as_str)
                        && !enc.is_empty()
                    {
                        body_parts.push(enc.to_owned());
                    }
                }
                _ => {}
            }
        }
    }

    let mut data = sanitized_payload;
    if let Some(mt) = message_type {
        data.entry("message_type").or_insert(Value::String(mt));
    }
    if let Some(tn) = task_name {
        data.entry("task_name").or_insert(Value::String(tn));
    }
    if let Some(s) = sender {
        data.entry("sender").or_insert(Value::String(s));
    }
    if has_content_array || !body_parts.is_empty() {
        data.entry("body")
            .or_insert_with(|| Value::String(body_parts.join("")));
    }
    if let Some(tt) = trigger_turn {
        data.entry("trigger_turn").or_insert(Value::Bool(tt));
    }
    Value::Object(data)
}

fn extract_message_text(content: Option<&Value>) -> Option<String> {
    let parts = content.and_then(Value::as_array)?;
    let mut out = String::new();
    for part in parts {
        if let Some(text) = part
            .as_object()
            .and_then(|o| o.get("text"))
            .and_then(Value::as_str)
        {
            out.push_str(text);
        }
    }
    Some(out)
}

fn extract_top_level_extras(
    obj: &Map<String, Value>,
    ordinal_ok: bool,
    timestamp_ok: bool,
    omitted_fields: &mut Vec<String>,
    exclusion_reasons: &mut Vec<String>,
) -> Value {
    let mut raw_extra = Map::new();
    for (k, v) in obj {
        let is_handled = match k.as_str() {
            "type" | "payload" => true,
            "ordinal" => ordinal_ok,
            "timestamp" => timestamp_ok,
            _ => false,
        };
        if !is_handled {
            raw_extra.insert(k.clone(), v.clone());
        }
    }
    if raw_extra.is_empty() {
        return Value::Null;
    }
    match sanitize_value(&Value::Object(raw_extra), omitted_fields, exclusion_reasons) {
        Value::Object(sanitized) if !sanitized.is_empty() => Value::Object(sanitized),
        _ => Value::Null,
    }
}

fn project_rollout_record(
    line_index: usize,
    obj: &Map<String, Value>,
    pending_trigger_turn: &mut Option<bool>,
) -> Result<Value> {
    let record_type = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or("rollout record missing string `type`")?;
    let ordinal = obj.get("ordinal").and_then(Value::as_i64);
    let ordinal_ok = !obj.contains_key("ordinal")
        || obj.get("ordinal").is_some_and(Value::is_null)
        || ordinal.is_some();
    let timestamp = obj.get("timestamp").and_then(Value::as_str).map(str::to_owned);
    let timestamp_ok = !obj.contains_key("timestamp")
        || obj.get("timestamp").is_some_and(Value::is_null)
        || timestamp.is_some();
    let payload_val = obj.get("payload").unwrap_or(&Value::Null);
    let payload_obj = payload_val.as_object();

    let mut omitted_fields: Vec<String> = Vec::new();
    let mut exclusion_reasons: Vec<String> = Vec::new();
    let extra_fields = extract_top_level_extras(
        obj,
        ordinal_ok,
        timestamp_ok,
        &mut omitted_fields,
        &mut exclusion_reasons,
    );

    if record_type == "inter_agent_communication_metadata" {
        let trigger = payload_obj
            .and_then(|p| p.get("trigger_turn"))
            .and_then(Value::as_bool);
        *pending_trigger_turn = trigger;
        let data = sanitize_value(payload_val, &mut omitted_fields, &mut exclusion_reasons);
        return Ok(json!({
            "line_index": line_index,
            "ordinal": ordinal,
            "timestamp": timestamp,
            "record_type": record_type,
            "event_kind": "inter_agent_communication_metadata",
            "category": "inter_agent_metadata",
            "turn_id": obj.get("turn_id").and_then(Value::as_str),
            "item_id": Value::Null,
            "role": Value::Null,
            "excluded": false,
            "exclusion_reasons": exclusion_reasons,
            "omitted_fields": omitted_fields,
            "extra_fields": extra_fields,
            "data": data,
        }));
    }

    let trigger_for_this = if record_type == "response_item"
        && payload_obj.and_then(|p| p.get("type")).and_then(Value::as_str) == Some("agent_message")
    {
        pending_trigger_turn.take()
    } else {
        *pending_trigger_turn = None;
        None
    };

    let turn_id = payload_obj
        .and_then(extract_turn_id)
        .or_else(|| obj.get("turn_id").and_then(Value::as_str).map(str::to_owned));

    match record_type {
        "session_meta" => {
            let data = sanitize_value(payload_val, &mut omitted_fields, &mut exclusion_reasons);
            let item_id = payload_obj
                .and_then(|p| p.get("id"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            Ok(json!({
                "line_index": line_index,
                "ordinal": ordinal,
                "timestamp": timestamp,
                "record_type": record_type,
                "event_kind": "session_meta",
                "category": "session_meta",
                "turn_id": turn_id,
                "item_id": item_id,
                "role": Value::Null,
                "excluded": false,
                "exclusion_reasons": exclusion_reasons,
                "omitted_fields": omitted_fields,
                "extra_fields": extra_fields,
                "data": data,
            }))
        }
        "world_state" => {
            push_unique(&mut omitted_fields, "payload");
            push_unique(&mut exclusion_reasons, "environment_snapshot");
            Ok(json!({
                "line_index": line_index,
                "ordinal": ordinal,
                "timestamp": timestamp,
                "record_type": record_type,
                "event_kind": "world_state",
                "category": "excluded",
                "turn_id": turn_id,
                "item_id": Value::Null,
                "role": Value::Null,
                "excluded": true,
                "exclusion_reasons": exclusion_reasons,
                "omitted_fields": omitted_fields,
                "extra_fields": extra_fields,
                "data": Value::Null,
            }))
        }
        "turn_context" => {
            let data = sanitize_value(payload_val, &mut omitted_fields, &mut exclusion_reasons);
            Ok(json!({
                "line_index": line_index,
                "ordinal": ordinal,
                "timestamp": timestamp,
                "record_type": record_type,
                "event_kind": "turn_context",
                "category": "context",
                "turn_id": turn_id,
                "item_id": Value::Null,
                "role": Value::Null,
                "excluded": false,
                "exclusion_reasons": exclusion_reasons,
                "omitted_fields": omitted_fields,
                "extra_fields": extra_fields,
                "data": data,
            }))
        }
        "token_usage_record" => {
            let data = sanitize_value(payload_val, &mut omitted_fields, &mut exclusion_reasons);
            Ok(json!({
                "line_index": line_index,
                "ordinal": ordinal,
                "timestamp": timestamp,
                "record_type": record_type,
                "event_kind": "token_usage_record",
                "category": "usage",
                "turn_id": turn_id,
                "item_id": Value::Null,
                "role": Value::Null,
                "excluded": false,
                "exclusion_reasons": exclusion_reasons,
                "omitted_fields": omitted_fields,
                "extra_fields": extra_fields,
                "data": data,
            }))
        }
        "response_item" => {
            let payload = payload_obj.ok_or("response_item missing payload object")?;
            let sub_type = payload
                .get("type")
                .and_then(Value::as_str)
                .ok_or("response_item payload missing string `type`")?;
            let item_id = payload
                .get("id")
                .or_else(|| payload.get("call_id"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let role = payload
                .get("role")
                .and_then(Value::as_str)
                .map(str::to_owned);

            match sub_type {
                "agent_message" => {
                    let sanitized = sanitize_agent_message_payload(
                        payload,
                        &mut omitted_fields,
                        &mut exclusion_reasons,
                    );
                    let data = build_agent_message_data(sanitized, trigger_for_this);
                    Ok(json!({
                        "line_index": line_index,
                        "ordinal": ordinal,
                        "timestamp": timestamp,
                        "record_type": record_type,
                        "event_kind": sub_type,
                        "category": "agent_message",
                        "turn_id": turn_id,
                        "item_id": item_id,
                        "role": role,
                        "excluded": false,
                        "exclusion_reasons": exclusion_reasons,
                        "omitted_fields": omitted_fields,
                        "extra_fields": extra_fields,
                        "data": data,
                    }))
                }
                "message" => {
                    if matches!(role.as_deref(), Some("developer" | "system")) {
                        push_unique(&mut omitted_fields, "content");
                        push_unique(&mut exclusion_reasons, "internal_prompt");
                        return Ok(json!({
                            "line_index": line_index,
                            "ordinal": ordinal,
                            "timestamp": timestamp,
                            "record_type": record_type,
                            "event_kind": sub_type,
                            "category": "excluded",
                            "turn_id": turn_id,
                            "item_id": item_id,
                            "role": role,
                            "excluded": true,
                            "exclusion_reasons": exclusion_reasons,
                            "omitted_fields": omitted_fields,
                            "extra_fields": extra_fields,
                            "data": Value::Null,
                        }));
                    }
                    if role.as_deref() == Some("user") && is_environment_snapshot_message(payload) {
                        push_unique(&mut omitted_fields, "content");
                        push_unique(&mut exclusion_reasons, "environment_snapshot");
                        return Ok(json!({
                            "line_index": line_index,
                            "ordinal": ordinal,
                            "timestamp": timestamp,
                            "record_type": record_type,
                            "event_kind": sub_type,
                            "category": "excluded",
                            "turn_id": turn_id,
                            "item_id": item_id,
                            "role": role,
                            "excluded": true,
                            "exclusion_reasons": exclusion_reasons,
                            "omitted_fields": omitted_fields,
                            "extra_fields": extra_fields,
                            "data": Value::Null,
                        }));
                    }
                    let mut data =
                        sanitize_value(payload_val, &mut omitted_fields, &mut exclusion_reasons);
                    if let Some(map) = data.as_object_mut()
                        && let Some(text) = extract_message_text(map.get("content"))
                    {
                        map.insert("text".into(), Value::String(text));
                    }
                    Ok(json!({
                        "line_index": line_index,
                        "ordinal": ordinal,
                        "timestamp": timestamp,
                        "record_type": record_type,
                        "event_kind": sub_type,
                        "category": "message",
                        "turn_id": turn_id,
                        "item_id": item_id,
                        "role": role,
                        "excluded": false,
                        "exclusion_reasons": exclusion_reasons,
                        "omitted_fields": omitted_fields,
                        "extra_fields": extra_fields,
                        "data": data,
                    }))
                }
                "reasoning" => {
                    let mut data =
                        sanitize_value(payload_val, &mut omitted_fields, &mut exclusion_reasons);
                    if let Some(map) = data.as_object_mut() {
                        for key in ["content", "raw_content", "encrypted_content"] {
                            if payload.get(key).is_some_and(|v| !v.is_null()) {
                                map.remove(key);
                                push_unique(&mut omitted_fields, key);
                                push_unique(&mut exclusion_reasons, "raw_reasoning");
                            }
                        }
                    }
                    Ok(json!({
                        "line_index": line_index,
                        "ordinal": ordinal,
                        "timestamp": timestamp,
                        "record_type": record_type,
                        "event_kind": sub_type,
                        "category": "reasoning",
                        "turn_id": turn_id,
                        "item_id": item_id,
                        "role": role,
                        "excluded": false,
                        "exclusion_reasons": exclusion_reasons,
                        "omitted_fields": omitted_fields,
                        "extra_fields": extra_fields,
                        "data": data,
                    }))
                }
                "function_call"
                | "function_call_output"
                | "custom_tool_call"
                | "custom_tool_call_output"
                | "local_shell_call"
                | "web_search_call"
                | "mcp_tool_call"
                | "mcp_call"
                | "mcp_list_tools"
                | "mcp_approval_request"
                | "mcp_approval_response" => {
                    let data =
                        sanitize_value(payload_val, &mut omitted_fields, &mut exclusion_reasons);
                    Ok(json!({
                        "line_index": line_index,
                        "ordinal": ordinal,
                        "timestamp": timestamp,
                        "record_type": record_type,
                        "event_kind": sub_type,
                        "category": "tool",
                        "turn_id": turn_id,
                        "item_id": item_id,
                        "role": role,
                        "excluded": false,
                        "exclusion_reasons": exclusion_reasons,
                        "omitted_fields": omitted_fields,
                        "extra_fields": extra_fields,
                        "data": data,
                    }))
                }
                _ => {
                    let data =
                        sanitize_value(payload_val, &mut omitted_fields, &mut exclusion_reasons);
                    Ok(json!({
                        "line_index": line_index,
                        "ordinal": ordinal,
                        "timestamp": timestamp,
                        "record_type": record_type,
                        "event_kind": sub_type,
                        "category": "response_item",
                        "turn_id": turn_id,
                        "item_id": item_id,
                        "role": role,
                        "excluded": false,
                        "exclusion_reasons": exclusion_reasons,
                        "omitted_fields": omitted_fields,
                        "extra_fields": extra_fields,
                        "data": data,
                    }))
                }
            }
        }
        "event_msg" => {
            let payload = payload_obj.ok_or("event_msg missing payload object")?;
            let sub_type = payload
                .get("type")
                .and_then(Value::as_str)
                .ok_or("event_msg payload missing string `type`")?;
            let item_obj = payload.get("item").and_then(Value::as_object);
            let item_type = item_obj.and_then(|i| i.get("type")).and_then(Value::as_str);
            let item_id = item_obj
                .and_then(|i| i.get("id"))
                .or_else(|| payload.get("call_id"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let category = match sub_type {
                "token_count" => "usage",
                "item_completed" | "item_started"
                    if matches!(
                        item_type,
                        Some(
                            "CommandExecution"
                                | "McpToolCall"
                                | "FileChange"
                                | "DynamicToolCall"
                                | "WebSearch"
                                | "CollabAgentToolCall"
                        )
                    ) =>
                {
                    "tool"
                }
                _ => "lifecycle",
            };
            let mut data =
                sanitize_value(payload_val, &mut omitted_fields, &mut exclusion_reasons);
            if item_type == Some("Reasoning")
                && let Some(raw_item) = item_obj
                && let Some(item_map) = data
                    .as_object_mut()
                    .and_then(|m| m.get_mut("item"))
                    .and_then(Value::as_object_mut)
            {
                for key in ["content", "raw_content", "encrypted_content"] {
                    if raw_item.get(key).is_some_and(|v| !v.is_null()) {
                        item_map.remove(key);
                        push_unique(&mut omitted_fields, key);
                        push_unique(&mut exclusion_reasons, "raw_reasoning");
                    }
                }
            }
            Ok(json!({
                "line_index": line_index,
                "ordinal": ordinal,
                "timestamp": timestamp,
                "record_type": record_type,
                "event_kind": sub_type,
                "category": category,
                "turn_id": turn_id,
                "item_id": item_id,
                "role": Value::Null,
                "excluded": false,
                "exclusion_reasons": exclusion_reasons,
                "omitted_fields": omitted_fields,
                "extra_fields": extra_fields,
                "data": data,
            }))
        }
        _ => {
            push_unique(&mut omitted_fields, "payload");
            push_unique(&mut exclusion_reasons, "unrecognized_record");
            Ok(json!({
                "line_index": line_index,
                "ordinal": ordinal,
                "timestamp": timestamp,
                "record_type": record_type,
                "event_kind": Value::Null,
                "category": "excluded",
                "turn_id": turn_id,
                "item_id": Value::Null,
                "role": Value::Null,
                "excluded": true,
                "exclusion_reasons": exclusion_reasons,
                "omitted_fields": omitted_fields,
                "extra_fields": extra_fields,
                "data": Value::Null,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const ROOT_TID: &str = "019d0000-0000-7000-8000-000000000001";
    const CHILD_TID: &str = "019d0000-0000-7000-8000-000000000002";
    const OTHER_TID: &str = "019d0000-0000-7000-8000-000000000003";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "harnctl-{prefix}-{}-{n}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn events_parser() -> clap::Command {
        BINDINGS
            .iter()
            .find(|op| op.name == "session.rollout.events")
            .unwrap()
            .contract
            .unwrap()
            .parser()
    }

    fn mock_server(script: &str) -> Command {
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args(["-u", "-c", script]);
        cmd
    }

    fn fast_config() -> Config {
        Config {
            timeout: Duration::from_secs(3),
            shutdown_timeout: Duration::from_secs(1),
            ..Config::default()
        }
    }

    #[test]
    fn reads_only_the_bounded_header() {
        let header =
            r#"{"type":"session_meta","payload":{"id":"019d0000-0000-7000-8000-000000000001"}}"#;
        let data = format!("{header}\nnot-yet-complete");
        assert_eq!(
            read_header(data.as_bytes()).unwrap(),
            "019d0000-0000-7000-8000-000000000001"
        );
        for bad in [
            format!("{{}}\n{header}"),
            header.replace("019d", "xxxx"),
            " ".repeat(MAX_HEADER_LINE_BYTES + 1) + header,
        ] {
            assert!(read_header(bad.as_bytes()).is_err());
        }
    }

    #[test]
    fn events_query_validates_args_bounds_and_cursors() {
        let parser = events_parser();
        let dir = TempDir::new("rollout-query");
        let proj = dir.path().to_str().unwrap();

        let minimal = parser
            .clone()
            .try_get_matches_from(["rollout session events", "--project", proj, ROOT_TID])
            .unwrap();
        let q = parse_events_query(&minimal).unwrap();
        assert_eq!(q.thread_id, ROOT_TID);
        assert_eq!(q.parent_id, None);
        assert_eq!(q.start_line, 0);
        assert_eq!(q.limit, DEFAULT_EVENTS_LIMIT);

        let full = parser
            .clone()
            .try_get_matches_from([
                "rollout session events",
                "--project",
                proj,
                "--parent",
                ROOT_TID,
                "--turn",
                "turn-1",
                "--kind",
                "agent_message",
                "--kind",
                "tool",
                "--cursor",
                "line:12",
                "--limit",
                "25",
                CHILD_TID,
            ])
            .unwrap();
        let q = parse_events_query(&full).unwrap();
        assert_eq!(q.parent_id.as_deref(), Some(ROOT_TID));
        assert_eq!(q.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(
            q.kinds,
            Some(vec!["agent_message".to_owned(), "tool".to_owned()])
        );
        assert_eq!(q.start_line, 12);
        assert_eq!(q.limit, 25);

        for bad in [
            vec!["--project", proj, "--parent", ROOT_TID, ROOT_TID],
            vec!["--project", proj, "--parent", "bad-id", CHILD_TID],
            vec!["--project", proj, ROOT_TID.to_ascii_uppercase().as_str()],
            vec!["--project", proj, "--cursor", "", ROOT_TID],
            vec!["--project", proj, "--cursor", "12", ROOT_TID],
            vec!["--project", proj, "--limit", "0", ROOT_TID],
            vec!["--project", proj, "--limit", "2001", ROOT_TID],
            vec!["--project", proj, "--turn", "   ", ROOT_TID],
        ] {
            let mut argv = vec!["rollout session events"];
            argv.extend(bad.iter().copied());
            let m = parser.clone().try_get_matches_from(argv).unwrap();
            assert!(parse_events_query(&m).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn resolves_scoped_rollout_and_rejects_symlinks_or_outside_paths() {
        let dir = TempDir::new("rollout-scope");
        let home = dir.path().join("codex-home");
        let sessions = home.join("sessions/2026/12/20");
        let archived = home.join("archived_sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&archived).unwrap();

        let good_file = sessions.join(format!("rollout-2026-12-20T00-00-00-{CHILD_TID}.jsonl"));
        fs::write(&good_file, "{}\n").unwrap();
        let archived_file = archived.join(format!("rollout-2026-12-20T00-00-00-{CHILD_TID}.jsonl"));
        fs::write(&archived_file, "{}\n").unwrap();

        let uid = current_uid();
        assert_eq!(
            resolve_scoped_rollout_path(
                home.to_str().unwrap(),
                good_file.to_str().unwrap(),
                CHILD_TID,
                uid,
            )
            .unwrap(),
            good_file
        );
        assert_eq!(
            resolve_scoped_rollout_path(
                home.to_str().unwrap(),
                archived_file.to_str().unwrap(),
                CHILD_TID,
                uid,
            )
            .unwrap(),
            archived_file
        );

        // Symlinked rollout file must be rejected.
        let outside = dir.path().join("secret.jsonl");
        fs::write(&outside, "{}\n").unwrap();
        let link_file = sessions.join(format!("rollout-2026-12-20T00-00-00-{OTHER_TID}.jsonl"));
        symlink(&outside, &link_file).unwrap();
        assert!(
            resolve_scoped_rollout_path(
                home.to_str().unwrap(),
                link_file.to_str().unwrap(),
                OTHER_TID,
                uid,
            )
            .is_err()
        );

        // Symlinked directory under sessions must be rejected.
        let outside_dir = dir.path().join("outside-dir");
        fs::create_dir_all(&outside_dir).unwrap();
        let link_dir_target = outside_dir.join(format!("rollout-2026-12-20T00-00-00-{ROOT_TID}.jsonl"));
        fs::write(&link_dir_target, "{}\n").unwrap();
        let link_dir = home.join("sessions/2026/12/link");
        symlink(&outside_dir, &link_dir).unwrap();
        let via_dir_link = link_dir.join(format!("rollout-2026-12-20T00-00-00-{ROOT_TID}.jsonl"));
        assert!(
            resolve_scoped_rollout_path(
                home.to_str().unwrap(),
                via_dir_link.to_str().unwrap(),
                ROOT_TID,
                uid,
            )
            .is_err()
        );

        // Non-rollout path inside codex_home (auth.json / config.toml) and wrong thread ID fail.
        let auth_file = home.join("auth.json");
        fs::write(&auth_file, "{}").unwrap();
        for bad_path in [
            auth_file.to_str().unwrap().to_owned(),
            outside.to_str().unwrap().to_owned(),
            sessions
                .join(format!("rollout-2026-12-20T00-00-00-{ROOT_TID}.jsonl"))
                .to_str()
                .unwrap()
                .to_owned(),
        ] {
            assert!(
                resolve_scoped_rollout_path(home.to_str().unwrap(), &bad_path, CHILD_TID, uid)
                    .is_err(),
                "expected rejection for {bad_path}"
            );
        }
    }

    #[test]
    fn mock_app_server_recovers_v2_and_v1_rollout_records_with_exclusions_and_pagination() {
        let dir = TempDir::new("rollout-e2e");
        let codex_home = dir.path().join("codex-home");
        let sessions = codex_home.join("sessions/2026/12/20");
        let proj_a = dir.path().join("proj-a");
        let proj_b = dir.path().join("proj-b");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&proj_a).unwrap();
        fs::create_dir_all(&proj_b).unwrap();

        let child_rollout = sessions.join(format!("rollout-2026-12-20T00-00-00-{CHILD_TID}.jsonl"));
        let lines = vec![
            json!({
                "timestamp": "2026-12-20T22:00:00.000Z",
                "ordinal": 0,
                "type": "session_meta",
                "payload": {
                    "id": CHILD_TID,
                    "parent_thread_id": ROOT_TID,
                    "session_id": ROOT_TID,
                    "cwd": proj_a.to_str().unwrap(),
                    "cli_version": "0.179.0",
                    "agent_nickname": "Hubble",
                    "agent_path": "/root/w1",
                    "multi_agent_version": "v2",
                    "base_instructions": {"text": "SECRET_SYSTEM_PROMPT"},
                    "source": {"subagent": {"thread_spawn": {"parent_thread_id": ROOT_TID, "depth": 1, "agent_path": "/root/w1"}}}
                }
            }),
            json!({
                "timestamp": "2026-12-20T22:00:00.001Z",
                "ordinal": 1,
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "id": "msg_dev",
                    "role": "developer",
                    "content": [{"type": "input_text", "text": "SECRET_DEV_PROMPT"}],
                    "internal_chat_message_metadata_passthrough": {"turn_id": "turn-1"}
                }
            }),
            json!({
                "timestamp": "2026-12-20T22:00:00.002Z",
                "ordinal": 2,
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "id": "msg_env",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "<environment_context><cwd>/tmp</cwd></environment_context>"}],
                    "internal_chat_message_metadata_passthrough": {
                        "turn_id": "turn-1",
                        "content_item_kinds": ["environments.environment_context"]
                    }
                }
            }),
            json!({
                "timestamp": "2026-12-20T22:00:00.003Z",
                "ordinal": 3,
                "type": "world_state",
                "payload": {"full": true, "state": {"environments": {"secret": 1}}}
            }),
            json!({
                "timestamp": "2026-12-20T22:00:00.004Z",
                "ordinal": 4,
                "type": "inter_agent_communication_metadata",
                "payload": {"trigger_turn": true}
            }),
            json!({
                "timestamp": "2026-12-20T22:00:00.005Z",
                "ordinal": 5,
                "type": "response_item",
                "payload": {
                    "type": "agent_message",
                    "id": "amsg_1",
                    "author": "/root",
                    "recipient": "/root/w1",
                    "content": [
                        {"type": "input_text", "text": "Message Type: NEW_TASK\nTask name: /root/w1\nSender: /root\nPayload:\n"},
                        {"type": "encrypted_content", "encrypted_content": "CHILD_ASSIGNMENT_TEXT"}
                    ],
                    "internal_chat_message_metadata_passthrough": {"turn_id": "turn-1"}
                }
            }),
            json!({
                "timestamp": "2026-12-20T22:00:00.006Z",
                "ordinal": 6,
                "type": "response_item",
                "payload": {
                    "type": "reasoning",
                    "id": "rs_1",
                    "summary": [{"type": "summary_text", "text": "SAFE_SUMMARY"}],
                    "content": [{"type": "reasoning_text", "text": "RAW_HIDDEN_REASONING"}],
                    "encrypted_content": "ENC_COT_BLOB",
                    "internal_chat_message_metadata_passthrough": {"turn_id": "turn-1"}
                }
            }),
            json!({
                "timestamp": "2026-12-20T22:00:00.007Z",
                "ordinal": 7,
                "type": "response_item",
                "payload": {
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "c1",
                    "name": "exec_command",
                    "arguments": "{\"cmd\":\"echo hi\"}",
                    "internal_chat_message_metadata_passthrough": {"turn_id": "turn-1"}
                }
            }),
            json!({
                "timestamp": "2026-12-20T22:00:00.008Z",
                "ordinal": 8,
                "type": "event_msg",
                "payload": {
                    "type": "item_completed",
                    "thread_id": CHILD_TID,
                    "turn_id": "turn-1",
                    "item": {"type": "Reasoning", "id": "rs_1", "summary_text": ["SAFE_SUMMARY"], "raw_content": ["RAW_HIDDEN_EVT"]}
                }
            }),
            json!({
                "timestamp": "2026-12-20T22:00:00.009Z",
                "ordinal": 9,
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "id": "msg_out",
                    "role": "assistant",
                    "phase": "final_answer",
                    "content": [{"type": "output_text", "text": "CHILD_FINAL_OUT"}],
                    "internal_chat_message_metadata_passthrough": {"turn_id": "turn-1"}
                }
            }),
        ];
        fs::write(
            &child_rollout,
            lines
                .iter()
                .map(|v| serde_json::to_string(v).unwrap())
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();

        let script = format!(
            r#"
import json, sys
codex_home = {codex_home:?}
proj_a = {proj_a:?}
proj_b = {proj_b:?}
root_id = {root_id:?}
child_id = {child_id:?}
other_id = {other_id:?}
child_path = {child_path:?}
threads = {{
    root_id: {{
        "id": root_id, "cwd": proj_a, "preview": "root", "ephemeral": False,
        "modelProvider": "local", "createdAt": 1, "updatedAt": 2,
        "status": {{"type": "idle"}}, "cliVersion": "0.179.0", "source": "vscode",
        "path": None, "turns": []
    }},
    child_id: {{
        "id": child_id, "parentThreadId": root_id, "cwd": proj_a, "preview": "", "ephemeral": False,
        "modelProvider": "local", "createdAt": 1, "updatedAt": 2,
        "status": {{"type": "idle"}}, "cliVersion": "0.179.0",
        "agentNickname": "Hubble", "agentRole": None,
        "source": {{"subAgent": {{"thread_spawn": {{"parent_thread_id": root_id, "depth": 1, "agent_path": "/root/w1"}}}}}},
        "path": child_path, "turns": []
    }},
    other_id: {{
        "id": other_id, "cwd": proj_b, "preview": "other", "ephemeral": False,
        "modelProvider": "local", "createdAt": 1, "updatedAt": 2,
        "status": {{"type": "idle"}}, "cliVersion": "0.179.0", "source": "vscode",
        "path": child_path, "turns": []
    }},
}}
for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    p = msg.get("params") or {{}}
    if m == "initialize":
        print(json.dumps({{"id": msg["id"], "result": {{
            "userAgent": "codex/0.179.0", "codexHome": codex_home,
            "platformFamily": "unix", "platformOs": "macos"
        }}}}), flush=True)
    elif m == "initialized":
        pass
    elif m == "thread/read":
        tid = p.get("threadId")
        if tid in threads:
            print(json.dumps({{"id": msg["id"], "result": {{"thread": threads[tid]}}}}), flush=True)
        else:
            print(json.dumps({{"id": msg["id"], "error": {{"code": -32600, "message": "thread not found"}}}}), flush=True)
"#,
            codex_home = codex_home.to_str().unwrap(),
            proj_a = proj_a.to_str().unwrap(),
            proj_b = proj_b.to_str().unwrap(),
            root_id = ROOT_TID,
            child_id = CHILD_TID,
            other_id = OTHER_TID,
            child_path = child_rollout.to_str().unwrap(),
        );

        let full_q = EventsQuery {
            project: proj_a.clone(),
            thread_id: CHILD_TID.to_owned(),
            parent_id: Some(ROOT_TID.to_owned()),
            turn_id: None,
            kinds: None,
            start_line: 0,
            limit: DEFAULT_EVENTS_LIMIT,
        };
        let res = read_events_with_command(mock_server(&script), fast_config(), &full_q).unwrap();
        assert!(EVENTS_RESPONSE_SHAPE.accepts(&res));
        let dump = serde_json::to_string(&res).unwrap();
        assert!(!dump.contains("SECRET_SYSTEM_PROMPT"), "{dump}");
        assert!(!dump.contains("SECRET_DEV_PROMPT"), "{dump}");
        assert!(!dump.contains("<environment_context>"), "{dump}");
        assert!(!dump.contains("RAW_HIDDEN_REASONING"), "{dump}");
        assert!(!dump.contains("ENC_COT_BLOB"), "{dump}");
        assert!(!dump.contains("RAW_HIDDEN_EVT"), "{dump}");

        let recs = res["records"].as_array().unwrap();
        assert_eq!(recs.len(), 10);
        assert_eq!(
            res["exclusions"]["stripped_internal_wrappers"],
            json!(["internal_chat_message_metadata_passthrough"])
        );
        assert_eq!(res["exclusions"]["excluded_record_count"], 3);
        assert_eq!(res["exclusions"]["redacted_field_record_count"], 6);
        assert_eq!(res["exclusions"]["scanned_excluded_record_count"], 3);
        assert_eq!(res["exclusions"]["scanned_redacted_field_record_count"], 6);
        assert_eq!(
            res["exclusions"]["by_reason"],
            json!({
                "environment_snapshot": 2,
                "internal_prompt": 2,
                "internal_wrapper": 4,
                "raw_reasoning": 2,
            })
        );
        assert_eq!(recs[5]["category"], "agent_message");
        assert_eq!(recs[5]["data"]["message_type"], "NEW_TASK");
        assert_eq!(recs[5]["data"]["body"], "CHILD_ASSIGNMENT_TEXT");
        assert_eq!(recs[5]["data"]["trigger_turn"], true);
        assert_eq!(
            recs[5]["omitted_fields"],
            json!(["internal_chat_message_metadata_passthrough"])
        );
        assert_eq!(recs[5]["exclusion_reasons"], json!(["internal_wrapper"]));
        assert_eq!(recs[9]["category"], "message");
        assert_eq!(recs[9]["role"], "assistant");
        assert_eq!(recs[9]["data"]["phase"], "final_answer");
        assert_eq!(recs[9]["data"]["text"], "CHILD_FINAL_OUT");

        // Pagination preserves trigger_turn across page boundary and stops cleanly at EOF.
        let p1_q = EventsQuery {
            limit: 5,
            ..full_q.clone()
        };
        let p1 = read_events_with_command(mock_server(&script), fast_config(), &p1_q).unwrap();
        assert_eq!(p1["truncated"], true);
        assert_eq!(p1["truncation_reason"], "limit");
        assert_eq!(p1["next_cursor"], "line:5");

        let p2_q = EventsQuery {
            start_line: 5,
            limit: 5,
            ..full_q.clone()
        };
        let p2 = read_events_with_command(mock_server(&script), fast_config(), &p2_q).unwrap();
        assert_eq!(p2["truncated"], false);
        assert_eq!(p2["next_cursor"], Value::Null);
        assert_eq!(p2["records"][0]["data"]["trigger_turn"], true);
        assert_eq!(p2["records"][0]["data"]["body"], "CHILD_ASSIGNMENT_TEXT");
        assert_eq!(p2["exclusions"]["excluded_record_count"], 0);
        assert_eq!(p2["exclusions"]["scanned_excluded_record_count"], 3);
        assert_eq!(p2["exclusions"]["redacted_field_record_count"], 5);
        assert_eq!(p2["exclusions"]["scanned_redacted_field_record_count"], 6);

        // Negative: wrong parent or cross-project must fail.
        let wrong_parent = EventsQuery {
            parent_id: Some(OTHER_TID.to_owned()),
            ..full_q.clone()
        };
        assert!(read_events_with_command(mock_server(&script), fast_config(), &wrong_parent).is_err());

        let cross_proj = EventsQuery {
            project: proj_b.clone(),
            parent_id: None,
            ..full_q.clone()
        };
        assert!(read_events_with_command(mock_server(&script), fast_config(), &cross_proj).is_err());

        // Caller-selected filtering by --kind and --turn distinguishes page vs scanned counts.
        let filtered_q = EventsQuery {
            turn_id: Some("turn-1".to_owned()),
            kinds: Some(vec!["agent_message".to_owned(), "message".to_owned()]),
            ..full_q.clone()
        };
        let filtered =
            read_events_with_command(mock_server(&script), fast_config(), &filtered_q).unwrap();
        assert_eq!(filtered["record_count"], 2);
        assert_eq!(filtered["records"][0]["category"], "agent_message");
        assert_eq!(filtered["records"][1]["category"], "message");
        assert_eq!(filtered["exclusions"]["excluded_record_count"], 0);
        assert_eq!(filtered["exclusions"]["scanned_excluded_record_count"], 3);

        // Negative: malformed JSONL line fails closed (no silent skip).
        let mut f = fs::OpenOptions::new().append(true).open(&child_rollout).unwrap();
        use std::io::Write;
        writeln!(f, "{{not-valid-json").unwrap();
        assert!(read_events_with_command(mock_server(&script), fast_config(), &full_q).is_err());
    }

    #[test]
    fn agent_message_sanitizes_secrets_and_preserves_unknown_and_top_level_fields() {
        let dir = TempDir::new("rollout-agent-sanitize");
        let rollout = dir
            .path()
            .join(format!("rollout-2026-12-20T00-00-00-{CHILD_TID}.jsonl"));
        let lines = vec![
            json!({
                "timestamp": "2026-12-20T22:00:00.000Z",
                "ordinal": 0,
                "type": "session_meta",
                "payload": {"id": CHILD_TID, "cwd": dir.path().to_str().unwrap()}
            }),
            json!({
                "timestamp": "2026-12-20T22:00:00.001Z",
                "ordinal": 1,
                "type": "response_item",
                "rollout_tag": "top-kept",
                "api_key": "top-secret-key",
                "payload": {
                    "type": "agent_message",
                    "id": "amsg_s1",
                    "role": "assistant",
                    "status": "delivered",
                    "api_key": "sk-live-secret",
                    "secret": "shh",
                    "raw_content": "hidden-agent-raw",
                    "encrypted_content": "top-level-hidden-enc",
                    "nested_meta": {"ok": 42, "password": "pw-hidden"},
                    "nullable_secret": null,
                    "content": [
                        {
                            "type": "input_text",
                            "text": "Message Type: MESSAGE\nTask name: /root/w1\nSender: /root\nPayload:\n",
                            "token_hint": "kept"
                        },
                        {
                            "type": "encrypted_content",
                            "encrypted_content": "VISIBLE_V2_BODY",
                            "secret": "part-secret"
                        }
                    ],
                    "internal_chat_message_metadata_passthrough": {"turn_id": "turn-s1"}
                }
            }),
        ];
        fs::write(
            &rollout,
            lines
                .iter()
                .map(|v| serde_json::to_string(v).unwrap())
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();

        let thread_obj: Map<String, Value> = serde_json::from_value(json!({
            "id": CHILD_TID,
            "cwd": dir.path().to_str().unwrap(),
            "status": {"type": "idle"},
            "source": "vscode"
        }))
        .unwrap();
        let query = EventsQuery {
            project: dir.path().to_path_buf(),
            thread_id: CHILD_TID.to_owned(),
            parent_id: None,
            turn_id: None,
            kinds: None,
            start_line: 0,
            limit: DEFAULT_EVENTS_LIMIT,
        };
        let res = read_rollout_file_with_bounds(
            &rollout,
            &thread_obj,
            &query,
            MAX_FILE_BYTES,
            MAX_LINES,
            MAX_LINE_BYTES,
        )
        .unwrap();
        assert!(EVENTS_RESPONSE_SHAPE.accepts(&res));
        let dump = serde_json::to_string(&res).unwrap();
        for leaked in [
            "top-secret-key",
            "sk-live-secret",
            "shh",
            "hidden-agent-raw",
            "top-level-hidden-enc",
            "pw-hidden",
            "part-secret",
        ] {
            assert!(!dump.contains(leaked), "leaked {leaked} in {dump}");
        }

        let rec = &res["records"][1];
        assert_eq!(rec["turn_id"], "turn-s1");
        assert_eq!(rec["extra_fields"], json!({"rollout_tag": "top-kept"}));
        assert_eq!(rec["data"]["role"], "assistant");
        assert_eq!(rec["data"]["status"], "delivered");
        assert_eq!(rec["data"]["nested_meta"], json!({"ok": 42}));
        assert_eq!(rec["data"]["message_type"], "MESSAGE");
        assert_eq!(rec["data"]["body"], "VISIBLE_V2_BODY");
        assert_eq!(
            rec["data"]["content"][1]["encrypted_content"],
            "VISIBLE_V2_BODY"
        );
        // Absent optional fields are not coerced to null.
        assert!(rec["data"].get("author").is_none());
        assert!(rec["data"].get("recipient").is_none());
        assert!(rec["data"].get("trigger_turn").is_none());

        let omitted = rec["omitted_fields"].as_array().unwrap();
        for expected in [
            "api_key",
            "secret",
            "raw_content",
            "encrypted_content",
            "password",
            "internal_chat_message_metadata_passthrough",
        ] {
            assert!(
                omitted.iter().any(|v| v == expected),
                "missing {expected} in {omitted:?}"
            );
        }
        let reasons = rec["exclusion_reasons"].as_array().unwrap();
        for expected in ["sensitive_key", "raw_reasoning", "internal_wrapper"] {
            assert!(
                reasons.iter().any(|v| v == expected),
                "missing {expected} in {reasons:?}"
            );
        }
    }

    #[test]
    fn bounded_pagination_stops_cleanly_at_max_lines_and_max_file_bytes() {
        let dir = TempDir::new("rollout-bounds");
        let rollout = dir
            .path()
            .join(format!("rollout-2026-12-20T00-00-00-{ROOT_TID}.jsonl"));
        let mut lines = vec![json!({
            "timestamp": "2026-12-20T22:00:00.000Z",
            "ordinal": 0,
            "type": "session_meta",
            "payload": {"id": ROOT_TID, "cwd": dir.path().to_str().unwrap()}
        })];
        for i in 1..10 {
            lines.push(json!({
                "timestamp": "2026-12-20T22:00:00.001Z",
                "ordinal": i,
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "id": format!("m_{i}"),
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": format!("msg-{i}")}]
                }
            }));
        }
        let text = lines
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let file_len = text.len() as u64;
        fs::write(&rollout, &text).unwrap();

        let thread_obj: Map<String, Value> = serde_json::from_value(json!({
            "id": ROOT_TID,
            "cwd": dir.path().to_str().unwrap(),
            "status": {"type": "idle"},
            "source": "vscode"
        }))
        .unwrap();
        let base_q = EventsQuery {
            project: dir.path().to_path_buf(),
            thread_id: ROOT_TID.to_owned(),
            parent_id: None,
            turn_id: None,
            kinds: None,
            start_line: 0,
            limit: 3,
        };

        // 1. max_lines = 5 allows bounded page --limit 3 --cursor line:0.
        let p1 = read_rollout_file_with_bounds(
            &rollout,
            &thread_obj,
            &base_q,
            MAX_FILE_BYTES,
            5,
            MAX_LINE_BYTES,
        )
        .unwrap();
        assert_eq!(p1["record_count"], 3);
        assert_eq!(p1["truncated"], true);
        assert_eq!(p1["truncation_reason"], "limit");
        assert_eq!(p1["next_cursor"], "line:3");

        // 2. Next page hits max_lines = 5 and stops cleanly with truncation_reason = "max_lines".
        let p2_q = EventsQuery {
            start_line: 3,
            limit: 5,
            ..base_q.clone()
        };
        let p2 = read_rollout_file_with_bounds(
            &rollout,
            &thread_obj,
            &p2_q,
            MAX_FILE_BYTES,
            5,
            MAX_LINE_BYTES,
        )
        .unwrap();
        assert_eq!(p2["record_count"], 2);
        assert_eq!(p2["truncated"], true);
        assert_eq!(p2["truncation_reason"], "max_lines");
        assert_eq!(p2["next_cursor"], Value::Null);

        // 3. Cursor at/beyond max_lines fails explicitly.
        let past_lines = EventsQuery {
            start_line: 5,
            ..base_q.clone()
        };
        assert!(
            read_rollout_file_with_bounds(
                &rollout,
                &thread_obj,
                &past_lines,
                MAX_FILE_BYTES,
                5,
                MAX_LINE_BYTES,
            )
            .is_err()
        );

        // 4. max_file_bytes smaller than file_len allows bounded early page and truncates cleanly at cap.
        let cap_bytes = file_len / 2;
        let b1 = read_rollout_file_with_bounds(
            &rollout,
            &thread_obj,
            &EventsQuery {
                limit: 2,
                ..base_q.clone()
            },
            cap_bytes,
            MAX_LINES,
            MAX_LINE_BYTES,
        )
        .unwrap();
        assert_eq!(b1["record_count"], 2);
        assert_eq!(b1["truncated"], true);
        assert_eq!(b1["truncation_reason"], "limit");

        let b2 = read_rollout_file_with_bounds(
            &rollout,
            &thread_obj,
            &EventsQuery {
                limit: 50,
                ..base_q.clone()
            },
            cap_bytes,
            MAX_LINES,
            MAX_LINE_BYTES,
        )
        .unwrap();
        assert_eq!(b2["truncated"], true);
        assert_eq!(b2["truncation_reason"], "max_file_bytes");
        assert_eq!(b2["next_cursor"], Value::Null);
        assert!(b2["record_count"].as_u64().unwrap() >= 2);
    }
}
