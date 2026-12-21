//! Read-only persisted session history recovery (paged turns, paged items, and deferred item reads)
//! via a disposable local Codex App Server (`0.179.0`).
//!
//! Every operation enforces exact `--project` + `<THREAD_ID>` ownership via `thread/read` on the
//! same App Server session before querying turn or item pages, preserves explicit pagination and
//! experimental API gating (`--experimental`), and labels every result as a persisted point-in-time
//! snapshot (`recovery.kind = "snapshot"`, `recovery.event_replay = false`) rather than event replay.

use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, InitializeCapabilities, NeutralWorkdir, codex_stdio_command,
};
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const SORT_DIRECTIONS: [&str; 2] = ["asc", "desc"];
const ITEMS_VIEWS: [&str; 3] = ["notLoaded", "summary", "full"];
const MAX_READ_ITEM_IDS: usize = 100;

const RECOVERY_SHAPE: Shape = Shape::Object(&[
    ("kind", Shape::String),
    ("event_replay", Shape::Boolean),
    ("experimental_api", Shape::Boolean),
    ("history_mode", Shape::Nullable(&Shape::String)),
]);

const TURN_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("items", Shape::Array(&Shape::Any)),
    ("itemsView", Shape::String),
    ("status", Shape::String),
]);

const ITEM_SUMMARY_SHAPE: Shape = Shape::Object(&[("id", Shape::String), ("type", Shape::String)]);

const ITEM_ENTRY_SHAPE: Shape =
    Shape::Object(&[("turnId", Shape::String), ("item", ITEM_SUMMARY_SHAPE)]);

const TURNS_LIST_RESPONSE: Shape = Shape::Object(&[
    ("recovery", RECOVERY_SHAPE),
    ("thread_id", Shape::String),
    ("project", Shape::String),
    ("data", Shape::Array(&TURN_SHAPE)),
    ("items_revision", Shape::Nullable(&Shape::String)),
    ("next_cursor", Shape::Nullable(&Shape::String)),
    ("backwards_cursor", Shape::Nullable(&Shape::String)),
]);

const ITEMS_LIST_RESPONSE: Shape = Shape::Object(&[
    ("recovery", RECOVERY_SHAPE),
    ("thread_id", Shape::String),
    ("project", Shape::String),
    ("turn_id", Shape::Nullable(&Shape::String)),
    ("data", Shape::Array(&ITEM_ENTRY_SHAPE)),
    ("next_cursor", Shape::Nullable(&Shape::String)),
    ("backwards_cursor", Shape::Nullable(&Shape::String)),
]);

const ITEMS_READ_RESPONSE: Shape = Shape::Object(&[
    ("recovery", RECOVERY_SHAPE),
    ("thread_id", Shape::String),
    ("project", Shape::String),
    ("turn_id", Shape::String),
    ("data", Shape::Array(&ITEM_ENTRY_SHAPE)),
]);

const fn app_server_impl(handle: fn(&ArgMatches) -> Result<Output>) -> Implementation {
    Implementation {
        id: "app-server",
        mechanism: crate::core::Mechanism::Stdio,
        custom: false,
        target: Target::Library(handle),
    }
}

const APP_SERVER_TURNS_LIST: &Implementation = &app_server_impl(list_turns);
const APP_SERVER_ITEMS_LIST: &Implementation = &app_server_impl(list_items);
const APP_SERVER_ITEMS_READ: &Implementation = &app_server_impl(read_items);

fn thread_id_arg() -> Arg {
    positional("THREAD_ID")
        .help("Target lowercase thread UUID (find via `harnctl codex app-server session list --project <DIR>`)")
}

fn sort_direction_arg() -> Arg {
    option("sort-direction", "DIR")
        .value_parser(SORT_DIRECTIONS)
        .help("Sort order for returned entries (`asc` or `desc`)")
}

fn defer_images_arg() -> Arg {
    flag("defer-images")
        .help("Omit inline image payloads from returned items (requires --experimental)")
}

fn defer_command_output_arg() -> Arg {
    flag("defer-command-output")
        .help("Omit command execution output payloads from items (requires --experimental and --turn)")
}

fn defer_mcp_output_arg() -> Arg {
    flag("defer-mcp-output")
        .help("Omit MCP tool call output payloads from items (requires --experimental and --turn)")
}

fn experimental_arg() -> Arg {
    flag("experimental").help("Enable App Server experimentalApi capability for this call")
}

fn turns_list_args() -> Vec<Arg> {
    vec![
        super::project_arg(),
        super::frame_limit_arg(),
        thread_id_arg(),
        super::limit_arg("COUNT"),
        super::cursor_arg(),
        sort_direction_arg(),
        option("items-view", "VIEW")
            .value_parser(ITEMS_VIEWS)
            .help("Detail level for turn items (`notLoaded`, `summary`, or `full`)"),
        defer_images_arg(),
        experimental_arg(),
    ]
}

fn items_list_args() -> Vec<Arg> {
    vec![
        super::project_arg(),
        super::frame_limit_arg(),
        thread_id_arg(),
        option("turn", "TURN_ID")
            .help("Optional turn ID to scope item listing (required with --anchor-item or --defer-*-output)"),
        super::limit_arg("COUNT"),
        super::cursor_arg(),
        option("anchor-item", "ITEM_ID")
            .help("Item ID to start listing from (requires --turn; cannot combine with --cursor)"),
        sort_direction_arg(),
        defer_images_arg(),
        defer_command_output_arg(),
        defer_mcp_output_arg(),
        experimental_arg(),
    ]
}

fn items_read_args() -> Vec<Arg> {
    vec![
        super::project_arg(),
        super::frame_limit_arg(),
        thread_id_arg(),
        option("turn", "TURN_ID")
            .required(true)
            .help("Turn ID containing the items to read (find via `harnctl codex app-server session turns`)"),
        option("item", "ITEM_ID")
            .required(true)
            .action(ArgAction::Append)
            .help("Item ID to read (repeatable, 1 to 100 items; requires --experimental)"),
        defer_images_arg(),
        defer_command_output_arg(),
        defer_mcp_output_arg(),
        experimental_arg(),
    ]
}

pub const BINDINGS: &[Binding] = &[
    Binding::new(
        "session.thread.turns.list",
        "Recover a paginated snapshot of persisted turns for an exact project and thread ID (deferImages/metadata require --experimental)",
        "app-server client->server thread/turns/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadTurnsList",
        APP_SERVER_TURNS_LIST,
    )
    .bind(Contract::read(
        "app-server session turns",
        turns_list_args,
        TURNS_LIST_RESPONSE,
    )),
    Binding::new(
        "session.thread.items.list",
        "Recover a paginated snapshot of persisted items for an exact project and thread ID, optionally scoped to one turn (deferImages/deferOutput require --experimental)",
        "app-server client->server thread/items/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadItemsList",
        APP_SERVER_ITEMS_LIST,
    )
    .bind(Contract::read(
        "app-server session items",
        items_list_args,
        ITEMS_LIST_RESPONSE,
    )),
    Binding::new(
        "session.thread.items.read",
        "Recover full persisted item snapshots by item ID for one turn in an exact project and thread [experimental; requires --experimental]",
        "app-server client->server thread/items/read · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadItemsRead",
        APP_SERVER_ITEMS_READ,
    )
    .bind(Contract::read(
        "app-server session items read",
        items_read_args,
        ITEMS_READ_RESPONSE,
    )),
];

#[derive(Debug, Clone, PartialEq)]
struct TurnsQuery {
    thread_id: String,
    params: Value,
    experimental_api: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct ItemsListQuery {
    thread_id: String,
    turn_id: Option<String>,
    params: Value,
    experimental_api: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct ItemsReadQuery {
    thread_id: String,
    turn_id: String,
    item_ids: Vec<String>,
    params: Value,
    experimental_api: bool,
}

pub fn list_turns(args: &ArgMatches) -> Result<Output> {
    let project = parse_project(args)?;
    let query = build_turns_query(args)?;
    let workdir = NeutralWorkdir::new()?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(workdir.path());
    let response = list_turns_with_command(
        cmd,
        super::with_frame_limit(args, Config::default())?,
        &project,
        &query,
    )?;
    Ok(Output::Json(response))
}

pub fn list_items(args: &ArgMatches) -> Result<Output> {
    let project = parse_project(args)?;
    let query = build_items_list_query(args)?;
    let workdir = NeutralWorkdir::new()?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(workdir.path());
    let response = list_items_with_command(
        cmd,
        super::with_frame_limit(args, Config::default())?,
        &project,
        &query,
    )?;
    Ok(Output::Json(response))
}

pub fn read_items(args: &ArgMatches) -> Result<Output> {
    let project = parse_project(args)?;
    let query = build_items_read_query(args)?;
    let workdir = NeutralWorkdir::new()?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(workdir.path());
    let response = read_items_with_command(
        cmd,
        super::with_frame_limit(args, Config::default())?,
        &project,
        &query,
    )?;
    Ok(Output::Json(response))
}

fn config_with_experimental(mut config: Config, experimental_api: bool) -> Config {
    config.capabilities = if experimental_api {
        Some(InitializeCapabilities {
            experimental_api: true,
            ..InitializeCapabilities::default()
        })
    } else {
        None
    };
    config
}

fn with_app_server<F>(command: Command, config: Config, op: F) -> Result<Value>
where
    F: FnOnce(&mut AppServerClient) -> Result<Value>,
{
    let mut client = AppServerClient::connect(command, config)?;
    let value = op(&mut client)?;
    client.shutdown()?;
    Ok(value)
}

/// Verify that `thread_id` exists and belongs to `expected_project` before fetching any turn or
/// item payloads. Returns the thread's recorded `historyMode` when present.
fn verify_thread_scope(
    client: &mut AppServerClient,
    expected_project: &Path,
    expected_thread_id: &str,
) -> Result<Option<String>> {
    let raw = client.request_raw(
        "thread/read",
        Some(json!({
            "threadId": expected_thread_id,
            "includeTurns": false,
        })),
    )?;
    let thread = raw
        .get("thread")
        .and_then(Value::as_object)
        .ok_or("app-server thread/read response missing `thread` object")?;
    let actual_id = thread
        .get("id")
        .and_then(Value::as_str)
        .ok_or("app-server thread/read response missing `thread.id`")?;
    if actual_id != expected_thread_id {
        return Err("app-server returned a mismatched thread ID".into());
    }
    let cwd = thread
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or("app-server thread/read response missing `thread.cwd`")?;
    if !super::same_project(expected_project, cwd) {
        return Err("thread does not belong to the requested project".into());
    }
    let history_mode = match thread.get("historyMode") {
        None | Some(Value::Null) => None,
        Some(Value::String(mode)) => Some(mode.clone()),
        Some(_) => return Err("app-server thread/read response has invalid `historyMode`".into()),
    };
    Ok(history_mode)
}

fn list_turns_with_command(
    command: Command,
    config: Config,
    project: &Path,
    query: &TurnsQuery,
) -> Result<Value> {
    let config = config_with_experimental(config, query.experimental_api);
    with_app_server(command, config, |client| {
        let history_mode = verify_thread_scope(client, project, &query.thread_id)?;
        let raw = client.request_raw("thread/turns/list", Some(query.params.clone()))?;
        validate_turns_list_response(project, query, history_mode, raw)
    })
}

fn list_items_with_command(
    command: Command,
    config: Config,
    project: &Path,
    query: &ItemsListQuery,
) -> Result<Value> {
    let config = config_with_experimental(config, query.experimental_api);
    with_app_server(command, config, |client| {
        let history_mode = verify_thread_scope(client, project, &query.thread_id)?;
        let raw = client.request_raw("thread/items/list", Some(query.params.clone()))?;
        validate_items_list_response(project, query, history_mode, raw)
    })
}

fn read_items_with_command(
    command: Command,
    config: Config,
    project: &Path,
    query: &ItemsReadQuery,
) -> Result<Value> {
    if !query.experimental_api {
        return Err(
            "app-server session items read uses experimental thread/items/read and requires --experimental"
                .into(),
        );
    }
    let config = config_with_experimental(config, true);
    with_app_server(command, config, |client| {
        let history_mode = verify_thread_scope(client, project, &query.thread_id)?;
        let raw = client.request_raw("thread/items/read", Some(query.params.clone()))?;
        validate_items_read_response(project, query, history_mode, raw)
    })
}

fn parse_project(args: &ArgMatches) -> Result<PathBuf> {
    let raw = args
        .get_one::<String>("project")
        .ok_or("missing --project directory")?;
    if raw.is_empty() {
        return Err("expected non-empty --project directory".into());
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

fn valid_thread_id(id: &str) -> bool {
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

fn parse_thread_id(args: &ArgMatches) -> Result<String> {
    let id = args
        .get_one::<String>("THREAD_ID")
        .ok_or("missing thread ID")?;
    if !valid_thread_id(id) {
        return Err("expected exact lowercase UUID thread ID".into());
    }
    Ok(id.clone())
}

fn parse_opaque_token(raw: &str, flag_name: &str) -> Result<String> {
    if raw.is_empty() || raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err(format!("expected non-empty {flag_name} without control characters").into());
    }
    Ok(raw.to_owned())
}

fn parse_limit(args: &ArgMatches) -> Result<Option<u32>> {
    match args.get_one::<String>("limit") {
        None => Ok(None),
        Some(raw) => {
            let limit: u32 = raw
                .parse()
                .map_err(|_| "expected positive integer for --limit")?;
            if limit == 0 {
                return Err("expected positive integer for --limit".into());
            }
            Ok(Some(limit))
        }
    }
}

fn build_defer_output(defer_command: bool, defer_mcp: bool) -> Option<Value> {
    if !defer_command && !defer_mcp {
        return None;
    }
    let mut map = Map::new();
    if defer_command {
        map.insert("commandExecution".into(), Value::Bool(true));
    }
    if defer_mcp {
        map.insert("mcpToolCall".into(), Value::Bool(true));
    }
    Some(Value::Object(map))
}

fn build_turns_query(args: &ArgMatches) -> Result<TurnsQuery> {
    let thread_id = parse_thread_id(args)?;
    let experimental_api = args.get_flag("experimental");
    let defer_images = args.get_flag("defer-images");
    if defer_images && !experimental_api {
        return Err("--defer-images requires --experimental (experimentalApi capability)".into());
    }

    let mut map = Map::new();
    map.insert("threadId".into(), Value::String(thread_id.clone()));
    if defer_images {
        map.insert("deferImages".into(), Value::Bool(true));
    }
    if let Some(cursor) = args.get_one::<String>("cursor") {
        map.insert(
            "cursor".into(),
            Value::String(parse_opaque_token(cursor, "--cursor")?),
        );
    }
    if let Some(limit) = parse_limit(args)? {
        map.insert("limit".into(), json!(limit));
    }
    if let Some(direction) = args.get_one::<String>("sort-direction") {
        map.insert("sortDirection".into(), Value::String(direction.clone()));
    }
    if let Some(items_view) = args.get_one::<String>("items-view") {
        map.insert("itemsView".into(), Value::String(items_view.clone()));
    }

    Ok(TurnsQuery {
        thread_id,
        params: Value::Object(map),
        experimental_api,
    })
}

fn build_items_list_query(args: &ArgMatches) -> Result<ItemsListQuery> {
    let thread_id = parse_thread_id(args)?;
    let experimental_api = args.get_flag("experimental");
    let defer_images = args.get_flag("defer-images");
    let defer_command = args.get_flag("defer-command-output");
    let defer_mcp = args.get_flag("defer-mcp-output");

    if defer_images && !experimental_api {
        return Err("--defer-images requires --experimental (experimentalApi capability)".into());
    }
    if (defer_command || defer_mcp) && !experimental_api {
        return Err(
            "--defer-command-output and --defer-mcp-output require --experimental (experimentalApi capability)"
                .into(),
        );
    }

    let turn_id = match args.get_one::<String>("turn") {
        Some(raw) => Some(parse_opaque_token(raw, "--turn")?),
        None => None,
    };

    if (defer_command || defer_mcp) && turn_id.is_none() {
        return Err(
            "--defer-command-output and --defer-mcp-output require --turn <TURN_ID>".into(),
        );
    }

    let cursor = match args.get_one::<String>("cursor") {
        Some(raw) => Some(parse_opaque_token(raw, "--cursor")?),
        None => None,
    };
    let anchor_item = match args.get_one::<String>("anchor-item") {
        Some(raw) => Some(parse_opaque_token(raw, "--anchor-item")?),
        None => None,
    };

    if cursor.is_some() && anchor_item.is_some() {
        return Err("--cursor and --anchor-item cannot be used together".into());
    }
    if anchor_item.is_some() && turn_id.is_none() {
        return Err("--anchor-item requires --turn <TURN_ID>".into());
    }

    let mut map = Map::new();
    map.insert("threadId".into(), Value::String(thread_id.clone()));
    if defer_images {
        map.insert("deferImages".into(), Value::Bool(true));
    }
    if let Some(ref tid) = turn_id {
        map.insert("turnId".into(), Value::String(tid.clone()));
    }
    if let Some(c) = cursor {
        map.insert("cursor".into(), Value::String(c));
    } else if let Some(item_id) = anchor_item {
        map.insert(
            "cursor".into(),
            json!({
                "type": "item",
                "itemId": item_id,
            }),
        );
    }
    if let Some(limit) = parse_limit(args)? {
        map.insert("limit".into(), json!(limit));
    }
    if let Some(direction) = args.get_one::<String>("sort-direction") {
        map.insert("sortDirection".into(), Value::String(direction.clone()));
    }
    if let Some(defer_output) = build_defer_output(defer_command, defer_mcp) {
        map.insert("deferOutput".into(), defer_output);
    }

    Ok(ItemsListQuery {
        thread_id,
        turn_id,
        params: Value::Object(map),
        experimental_api,
    })
}

fn build_items_read_query(args: &ArgMatches) -> Result<ItemsReadQuery> {
    let thread_id = parse_thread_id(args)?;
    let experimental_api = args.get_flag("experimental");
    if !experimental_api {
        return Err(
            "app-server session items read uses experimental thread/items/read and requires --experimental"
                .into(),
        );
    }

    let turn_id = parse_opaque_token(
        args.get_one::<String>("turn")
            .ok_or("missing --turn <TURN_ID>")?,
        "--turn",
    )?;

    let raw_items: Vec<String> = args
        .get_many::<String>("item")
        .ok_or("missing --item <ITEM_ID>")?
        .cloned()
        .collect();
    if raw_items.is_empty() || raw_items.len() > MAX_READ_ITEM_IDS {
        return Err(format!("expected 1 to {MAX_READ_ITEM_IDS} --item IDs").into());
    }
    let mut item_ids = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        item_ids.push(parse_opaque_token(&raw, "--item")?);
    }

    let defer_images = args.get_flag("defer-images");
    let defer_command = args.get_flag("defer-command-output");
    let defer_mcp = args.get_flag("defer-mcp-output");

    let mut map = Map::new();
    map.insert("threadId".into(), Value::String(thread_id.clone()));
    map.insert("turnId".into(), Value::String(turn_id.clone()));
    map.insert(
        "itemIds".into(),
        Value::Array(item_ids.iter().cloned().map(Value::String).collect()),
    );
    if defer_images {
        map.insert("deferImages".into(), Value::Bool(true));
    }
    if let Some(defer_output) = build_defer_output(defer_command, defer_mcp) {
        map.insert("deferOutput".into(), defer_output);
    }

    Ok(ItemsReadQuery {
        thread_id,
        turn_id,
        item_ids,
        params: Value::Object(map),
        experimental_api,
    })
}

fn recovery_envelope(experimental_api: bool, history_mode: Option<String>) -> Value {
    json!({
        "kind": "snapshot",
        "event_replay": false,
        "experimental_api": experimental_api,
        "history_mode": history_mode,
    })
}

fn optional_nullable_string(obj: &Map<String, Value>, key: &str, method: &str) -> Result<Value> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(Value::String(s)) => Ok(Value::String(s.clone())),
        Some(_) => Err(format!("app-server {method} response has non-string `{key}`").into()),
    }
}

fn required_nullable_string(obj: &Map<String, Value>, key: &str, method: &str) -> Result<Value> {
    match obj.get(key) {
        Some(Value::Null) => Ok(Value::Null),
        Some(Value::String(s)) => Ok(Value::String(s.clone())),
        None => Err(format!("app-server {method} response missing `{key}`").into()),
        Some(_) => Err(format!("app-server {method} response has non-string `{key}`").into()),
    }
}

fn validate_turns_list_response(
    project: &Path,
    query: &TurnsQuery,
    history_mode: Option<String>,
    raw: Value,
) -> Result<Value> {
    let obj = raw
        .as_object()
        .ok_or("app-server thread/turns/list response must be an object")?;
    let data = obj
        .get("data")
        .and_then(Value::as_array)
        .ok_or("app-server thread/turns/list response missing `data` array")?;
    for turn in data {
        if !TURN_SHAPE.accepts(turn) {
            return Err("app-server thread/turns/list returned a malformed turn entry".into());
        }
    }
    let items_revision = optional_nullable_string(obj, "itemsRevision", "thread/turns/list")?;
    let next_cursor = required_nullable_string(obj, "nextCursor", "thread/turns/list")?;
    let backwards_cursor = required_nullable_string(obj, "backwardsCursor", "thread/turns/list")?;
    let project_str = project
        .to_str()
        .ok_or("expected UTF-8 --project path")?
        .to_owned();

    Ok(json!({
        "recovery": recovery_envelope(query.experimental_api, history_mode),
        "thread_id": query.thread_id,
        "project": project_str,
        "data": data,
        "items_revision": items_revision,
        "next_cursor": next_cursor,
        "backwards_cursor": backwards_cursor,
    }))
}

fn validate_item_entries(
    data: &[Value],
    expected_turn_id: Option<&str>,
    allowed_item_ids: Option<&BTreeSet<&str>>,
    method: &str,
) -> Result<()> {
    for entry in data {
        if !ITEM_ENTRY_SHAPE.accepts(entry) {
            return Err(format!("app-server {method} returned a malformed item entry").into());
        }
        if let Some(turn_id) = expected_turn_id {
            let actual_turn = entry["turnId"].as_str().unwrap_or_default();
            if actual_turn != turn_id {
                return Err(format!(
                    "app-server {method} returned an item outside the requested turn"
                )
                .into());
            }
        }
        if let Some(allowed) = allowed_item_ids {
            let actual_item = entry["item"]["id"].as_str().unwrap_or_default();
            if !allowed.contains(actual_item) {
                return Err(format!("app-server {method} returned an unrequested item ID").into());
            }
        }
    }
    Ok(())
}

fn validate_items_list_response(
    project: &Path,
    query: &ItemsListQuery,
    history_mode: Option<String>,
    raw: Value,
) -> Result<Value> {
    let obj = raw
        .as_object()
        .ok_or("app-server thread/items/list response must be an object")?;
    let data = obj
        .get("data")
        .and_then(Value::as_array)
        .ok_or("app-server thread/items/list response missing `data` array")?;
    validate_item_entries(data, query.turn_id.as_deref(), None, "thread/items/list")?;
    let next_cursor = required_nullable_string(obj, "nextCursor", "thread/items/list")?;
    let backwards_cursor = required_nullable_string(obj, "backwardsCursor", "thread/items/list")?;
    let project_str = project
        .to_str()
        .ok_or("expected UTF-8 --project path")?
        .to_owned();

    Ok(json!({
        "recovery": recovery_envelope(query.experimental_api, history_mode),
        "thread_id": query.thread_id,
        "project": project_str,
        "turn_id": query.turn_id,
        "data": data,
        "next_cursor": next_cursor,
        "backwards_cursor": backwards_cursor,
    }))
}

fn validate_items_read_response(
    project: &Path,
    query: &ItemsReadQuery,
    history_mode: Option<String>,
    raw: Value,
) -> Result<Value> {
    let obj = raw
        .as_object()
        .ok_or("app-server thread/items/read response must be an object")?;
    let data = obj
        .get("data")
        .and_then(Value::as_array)
        .ok_or("app-server thread/items/read response missing `data` array")?;
    let allowed: BTreeSet<&str> = query.item_ids.iter().map(String::as_str).collect();
    validate_item_entries(
        data,
        Some(query.turn_id.as_str()),
        Some(&allowed),
        "thread/items/read",
    )?;
    let project_str = project
        .to_str()
        .ok_or("expected UTF-8 --project path")?
        .to_owned();

    Ok(json!({
        "recovery": recovery_envelope(true, history_mode),
        "thread_id": query.thread_id,
        "project": project_str,
        "turn_id": query.turn_id,
        "data": data,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

    fn parser_for(op_name: &str) -> clap::Command {
        BINDINGS
            .iter()
            .find(|op| op.name == op_name)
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

    const TID_A: &str = "019a1234-5678-7abc-8def-0123456789ab";
    const TID_B: &str = "019a1234-5678-7abc-8def-0123456789ac";

    #[test]
    fn turns_query_enforces_scope_pagination_and_experimental_gating() {
        let parser = parser_for("session.thread.turns.list");
        assert!(
            parser
                .clone()
                .try_get_matches_from(["app-server session turns"])
                .is_err()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from(["app-server session turns", TID_A])
                .is_err()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from(["app-server session turns", "--project", "/tmp"])
                .is_err()
        );

        let minimal = parser
            .clone()
            .try_get_matches_from(["app-server session turns", "--project", "/tmp", TID_A])
            .unwrap();
        let q = build_turns_query(&minimal).unwrap();
        assert!(!q.experimental_api);
        assert_eq!(q.params, json!({ "threadId": TID_A }));

        let full = parser
            .clone()
            .try_get_matches_from([
                "app-server session turns",
                "--project",
                "/tmp",
                TID_A,
                "--limit",
                "5",
                "--cursor",
                "turn-cur-1",
                "--sort-direction",
                "asc",
                "--items-view",
                "notLoaded",
                "--defer-images",
                "--experimental",
            ])
            .unwrap();
        let q = build_turns_query(&full).unwrap();
        assert!(q.experimental_api);
        assert_eq!(
            q.params,
            json!({
                "threadId": TID_A,
                "deferImages": true,
                "cursor": "turn-cur-1",
                "limit": 5,
                "sortDirection": "asc",
                "itemsView": "notLoaded",
            })
        );

        // --defer-images without --experimental is rejected before spawn.
        let un_gated = parser
            .clone()
            .try_get_matches_from([
                "app-server session turns",
                "--project",
                "/tmp",
                TID_A,
                "--defer-images",
            ])
            .unwrap();
        let err = build_turns_query(&un_gated).unwrap_err().to_string();
        assert!(err.contains("--experimental"), "{err}");

        for bad in [
            vec!["--limit", "0"],
            vec!["--limit", "abc"],
            vec!["--cursor", ""],
            vec!["--cursor", "bad\ncursor"],
        ] {
            let mut argv = vec!["app-server session turns", "--project", "/tmp", TID_A];
            argv.extend(bad);
            let m = parser.clone().try_get_matches_from(argv).unwrap();
            assert!(build_turns_query(&m).is_err());
        }

        let bad_tid = parser
            .clone()
            .try_get_matches_from([
                "app-server session turns",
                "--project",
                "/tmp",
                "NOT-A-UUID",
            ])
            .unwrap();
        assert!(build_turns_query(&bad_tid).is_err());
    }

    #[test]
    fn items_list_query_enforces_anchor_turn_and_experimental_gating() {
        let parser = parser_for("session.thread.items.list");

        let minimal = parser
            .clone()
            .try_get_matches_from(["app-server session items", "--project", "/tmp", TID_A])
            .unwrap();
        let q = build_items_list_query(&minimal).unwrap();
        assert!(!q.experimental_api);
        assert_eq!(q.turn_id, None);
        assert_eq!(q.params, json!({ "threadId": TID_A }));

        // Anchor item + defer output with --turn and --experimental.
        let anchored = parser
            .clone()
            .try_get_matches_from([
                "app-server session items",
                "--project",
                "/tmp",
                TID_A,
                "--turn",
                "turn-1",
                "--anchor-item",
                "item-1",
                "--limit",
                "10",
                "--sort-direction",
                "desc",
                "--defer-images",
                "--defer-command-output",
                "--defer-mcp-output",
                "--experimental",
            ])
            .unwrap();
        let q = build_items_list_query(&anchored).unwrap();
        assert!(q.experimental_api);
        assert_eq!(q.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(
            q.params,
            json!({
                "threadId": TID_A,
                "deferImages": true,
                "turnId": "turn-1",
                "cursor": { "type": "item", "itemId": "item-1" },
                "limit": 10,
                "sortDirection": "desc",
                "deferOutput": {
                    "commandExecution": true,
                    "mcpToolCall": true,
                }
            })
        );

        // Reject invalid flag combinations before spawning App Server.
        for bad in [
            // --anchor-item without --turn
            vec!["--anchor-item", "item-1"],
            // --cursor and --anchor-item together
            vec![
                "--turn",
                "turn-1",
                "--cursor",
                "c1",
                "--anchor-item",
                "item-1",
            ],
            // --defer-images without --experimental
            vec!["--defer-images"],
            // --defer-command-output without --experimental
            vec!["--turn", "turn-1", "--defer-command-output"],
            // --defer-mcp-output without --experimental
            vec!["--turn", "turn-1", "--defer-mcp-output"],
            // --defer-command-output without --turn even with --experimental
            vec!["--defer-command-output", "--experimental"],
            // --defer-mcp-output without --turn even with --experimental
            vec!["--defer-mcp-output", "--experimental"],
            // invalid limit / cursor / turn
            vec!["--limit", "0"],
            vec!["--cursor", "   "],
            vec!["--turn", "bad\nturn"],
        ] {
            let mut argv = vec!["app-server session items", "--project", "/tmp", TID_A];
            argv.extend(bad.iter().copied());
            let m = parser.clone().try_get_matches_from(argv).unwrap();
            assert!(
                build_items_list_query(&m).is_err(),
                "expected error for {bad:?}"
            );
        }
    }

    #[test]
    fn items_read_query_requires_experimental_turn_and_bounded_items() {
        let parser = parser_for("session.thread.items.read");
        assert!(
            parser
                .clone()
                .try_get_matches_from(["app-server session items read", "--project", "/tmp", TID_A])
                .is_err()
        );

        // Missing --experimental is rejected before spawn.
        let without_exp = parser
            .clone()
            .try_get_matches_from([
                "app-server session items read",
                "--project",
                "/tmp",
                TID_A,
                "--turn",
                "turn-1",
                "--item",
                "item-1",
            ])
            .unwrap();
        let err = build_items_read_query(&without_exp)
            .unwrap_err()
            .to_string();
        assert!(err.contains("--experimental"), "{err}");

        // Valid experimental request.
        let valid = parser
            .clone()
            .try_get_matches_from([
                "app-server session items read",
                "--project",
                "/tmp",
                TID_A,
                "--turn",
                "turn-1",
                "--item",
                "item-1",
                "--item",
                "item-2",
                "--defer-images",
                "--defer-command-output",
                "--experimental",
            ])
            .unwrap();
        let q = build_items_read_query(&valid).unwrap();
        assert!(q.experimental_api);
        assert_eq!(q.turn_id, "turn-1");
        assert_eq!(q.item_ids, vec!["item-1", "item-2"]);
        assert_eq!(
            q.params,
            json!({
                "threadId": TID_A,
                "turnId": "turn-1",
                "itemIds": ["item-1", "item-2"],
                "deferImages": true,
                "deferOutput": {
                    "commandExecution": true,
                }
            })
        );

        // Over 100 item IDs is rejected before spawn.
        let mut too_many = vec![
            "app-server session items read".to_string(),
            "--project".to_string(),
            "/tmp".to_string(),
            TID_A.to_string(),
            "--turn".to_string(),
            "turn-1".to_string(),
            "--experimental".to_string(),
        ];
        for i in 0..=MAX_READ_ITEM_IDS {
            too_many.push("--item".to_string());
            too_many.push(format!("item-{i}"));
        }
        let m = parser.clone().try_get_matches_from(too_many).unwrap();
        assert!(build_items_read_query(&m).is_err());
    }

    #[test]
    fn mock_app_server_enforces_project_scope_experimental_gating_and_snapshot_envelope() {
        let proj_a = TempDir::new("codex-hist-a");
        let proj_b = TempDir::new("codex-hist-b");

        let script = format!(
            r#"
import json, sys
proj_a = {proj_a:?}
proj_b = {proj_b:?}
tid_a = {tid_a:?}
tid_b = {tid_b:?}
exp = False
threads = {{
    tid_a: {{
        "id": tid_a, "cwd": proj_a, "historyMode": "paginated",
        "preview": "alpha", "ephemeral": False, "modelProvider": "local",
        "createdAt": 1700000001, "updatedAt": 1700000002,
        "status": {{"type": "notLoaded"}}, "cliVersion": "0.179.0", "turns": []
    }},
    tid_b: {{
        "id": tid_b, "cwd": proj_b, "historyMode": "paginated",
        "preview": "beta", "ephemeral": False, "modelProvider": "local",
        "createdAt": 1700000003, "updatedAt": 1700000004,
        "status": {{"type": "notLoaded"}}, "cliVersion": "0.179.0", "turns": []
    }},
}}
for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    p = msg.get("params") or {{}}
    if m == "initialize":
        caps = p.get("capabilities") or {{}}
        exp = bool(caps.get("experimentalApi"))
        print(json.dumps({{"id": msg["id"], "result": {{
            "userAgent": "codex/0.179.0", "codexHome": proj_a,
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
    elif m == "thread/turns/list":
        if p.get("deferImages") and not exp:
            print(json.dumps({{"id": msg["id"], "error": {{"code": -32600, "message": "deferImages requires experimentalApi"}}}}), flush=True)
        else:
            print(json.dumps({{"id": msg["id"], "result": {{
                "data": [{{"id": "turn-1", "items": [], "itemsView": "summary", "status": "completed"}}],
                "itemsRevision": "rev-1",
                "nextCursor": "cur-next",
                "backwardsCursor": "cur-back",
            }}}}), flush=True)
    elif m == "thread/items/list":
        print(json.dumps({{"id": msg["id"], "result": {{
            "data": [{{"turnId": "turn-1", "item": {{"id": "item-1", "type": "userMessage"}}, "startedAtMs": 1, "completedAtMs": 2}}],
            "nextCursor": None,
            "backwardsCursor": "item-back",
        }}}}), flush=True)
    elif m == "thread/items/read":
        if not exp:
            print(json.dumps({{"id": msg["id"], "error": {{"code": -32600, "message": "thread/items/read requires experimentalApi capability"}}}}), flush=True)
        else:
            print(json.dumps({{"id": msg["id"], "result": {{
                "data": [{{"turnId": "turn-1", "item": {{"id": "item-1", "type": "userMessage"}}, "startedAtMs": 1, "completedAtMs": 2}}],
            }}}}), flush=True)
"#,
            proj_a = proj_a.path().to_str().unwrap(),
            proj_b = proj_b.path().to_str().unwrap(),
            tid_a = TID_A,
            tid_b = TID_B,
        );

        // Positive: paged turns snapshot for proj_a + TID_A.
        let turns_q = TurnsQuery {
            thread_id: TID_A.to_string(),
            params: json!({ "threadId": TID_A, "limit": 1 }),
            experimental_api: false,
        };
        let turns =
            list_turns_with_command(mock_server(&script), fast_config(), proj_a.path(), &turns_q)
                .unwrap();
        assert!(TURNS_LIST_RESPONSE.accepts(&turns));
        assert_eq!(turns["recovery"]["kind"], "snapshot");
        assert_eq!(turns["recovery"]["event_replay"], false);
        assert_eq!(turns["recovery"]["experimental_api"], false);
        assert_eq!(turns["recovery"]["history_mode"], "paginated");
        assert_eq!(turns["next_cursor"], "cur-next");
        assert_eq!(turns["backwards_cursor"], "cur-back");
        assert_eq!(turns["items_revision"], "rev-1");

        // Negative: cross-project turns request for TID_B under proj_a must fail without leaking proj_b.
        let cross_turns_q = TurnsQuery {
            thread_id: TID_B.to_string(),
            params: json!({ "threadId": TID_B }),
            experimental_api: false,
        };
        let err = list_turns_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            &cross_turns_q,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("does not belong to the requested project"),
            "{err}"
        );
        assert!(!err.contains(proj_b.path().to_str().unwrap()), "{err}");

        // Positive: paged items snapshot for proj_a + TID_A + turn-1.
        let items_q = ItemsListQuery {
            thread_id: TID_A.to_string(),
            turn_id: Some("turn-1".to_string()),
            params: json!({ "threadId": TID_A, "turnId": "turn-1" }),
            experimental_api: false,
        };
        let items =
            list_items_with_command(mock_server(&script), fast_config(), proj_a.path(), &items_q)
                .unwrap();
        assert!(ITEMS_LIST_RESPONSE.accepts(&items));
        assert_eq!(items["recovery"]["kind"], "snapshot");
        assert_eq!(items["recovery"]["event_replay"], false);
        assert_eq!(items["turn_id"], "turn-1");

        // Negative: mismatched turnId in thread/items/list response is rejected.
        let wrong_turn_q = ItemsListQuery {
            thread_id: TID_A.to_string(),
            turn_id: Some("turn-other".to_string()),
            params: json!({ "threadId": TID_A, "turnId": "turn-other" }),
            experimental_api: false,
        };
        let err = list_items_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            &wrong_turn_q,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("outside the requested turn"), "{err}");

        // Positive: experimental thread/items/read snapshot for proj_a + TID_A + turn-1 + item-1.
        let read_q = ItemsReadQuery {
            thread_id: TID_A.to_string(),
            turn_id: "turn-1".to_string(),
            item_ids: vec!["item-1".to_string()],
            params: json!({
                "threadId": TID_A,
                "turnId": "turn-1",
                "itemIds": ["item-1"],
            }),
            experimental_api: true,
        };
        let read =
            read_items_with_command(mock_server(&script), fast_config(), proj_a.path(), &read_q)
                .unwrap();
        assert!(ITEMS_READ_RESPONSE.accepts(&read));
        assert_eq!(read["recovery"]["kind"], "snapshot");
        assert_eq!(read["recovery"]["event_replay"], false);
        assert_eq!(read["recovery"]["experimental_api"], true);

        // Negative: unrequested item ID in thread/items/read response is rejected.
        let unrequested_q = ItemsReadQuery {
            thread_id: TID_A.to_string(),
            turn_id: "turn-1".to_string(),
            item_ids: vec!["item-999".to_string()],
            params: json!({
                "threadId": TID_A,
                "turnId": "turn-1",
                "itemIds": ["item-999"],
            }),
            experimental_api: true,
        };
        let err = read_items_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            &unrequested_q,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("unrequested item ID"), "{err}");

        // Negative: cross-project items/read fails without leaking proj_b.
        let cross_read_q = ItemsReadQuery {
            thread_id: TID_B.to_string(),
            turn_id: "turn-1".to_string(),
            item_ids: vec!["item-1".to_string()],
            params: json!({
                "threadId": TID_B,
                "turnId": "turn-1",
                "itemIds": ["item-1"],
            }),
            experimental_api: true,
        };
        let err = read_items_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            &cross_read_q,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("does not belong to the requested project"),
            "{err}"
        );
        assert!(!err.contains(proj_b.path().to_str().unwrap()), "{err}");
    }
}
