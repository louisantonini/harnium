use crate::core::contract::*;
use crate::core::{Implementation, Output, Result, Target};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, InitializeCapabilities, NeutralWorkdir, codex_stdio_command,
};
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

const SORT_KEYS: [&str; 3] = ["created_at", "updated_at", "recency_at"];
const SORT_DIRECTIONS: [&str; 2] = ["asc", "desc"];
const SUBAGENT_SOURCE_KINDS: [&str; 5] = [
    "subAgent",
    "subAgentReview",
    "subAgentCompact",
    "subAgentThreadSpawn",
    "subAgentOther",
];

const SUBAGENT_THREAD: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("parentThreadId", Shape::String),
    ("preview", Shape::String),
    ("ephemeral", Shape::Boolean),
    ("modelProvider", Shape::String),
    ("createdAt", Shape::Integer),
    ("updatedAt", Shape::Integer),
    ("cwd", Shape::String),
    ("cliVersion", Shape::String),
    ("agentNickname", Shape::Nullable(&Shape::String)),
    ("agentRole", Shape::Nullable(&Shape::String)),
    ("turns", Shape::Array(&Shape::Any)),
]);

pub(super) const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("data", Shape::Array(&SUBAGENT_THREAD)),
    ("nextCursor", Shape::Nullable(&Shape::String)),
    ("backwardsCursor", Shape::Nullable(&Shape::String)),
]);

pub(super) const APP_SERVER_LIST: &Implementation = &Implementation {
    id: "app-server",
    mechanism: crate::core::Mechanism::Stdio,
    custom: false,
    target: Target::Library(list),
};

pub(super) fn args() -> Vec<Arg> {
    vec![
        super::super::project_arg(),
        super::super::frame_limit_arg(),
        positional("PARENT_THREAD_ID")
            .help("Lowercase UUID of the parent thread whose subagents to list (find via `harnctl codex app-server session list --project <DIR>`)"),
        flag("descendants")
            .help("List the full descendant subagent tree via ancestorThreadId instead of direct children only"),
        super::super::limit_arg("COUNT"),
        super::super::cursor_arg(),
        option("sort-key", "KEY")
            .value_parser(SORT_KEYS)
            .help("Field used to sort returned subagents (`created_at`, `updated_at`, or `recency_at`)"),
        option("sort-direction", "DIR")
            .value_parser(SORT_DIRECTIONS)
            .help("Sort order for returned subagents (`asc` or `desc`)"),
        option("source-kind", "KIND")
            .action(ArgAction::Append)
            .value_parser(SUBAGENT_SOURCE_KINDS)
            .help("Filter by subagent source kind (repeatable: subAgent, subAgentReview, subAgentCompact, subAgentThreadSpawn, subAgentOther)"),
        option("search", "TERM")
            .help("Case-sensitive substring filter on subagent preview/title"),
        flag("archived")
            .help("List archived subagent threads instead of active threads"),
    ]
}

const MAX_ANCESTOR_DEPTH: usize = 64;

struct QueryPlan {
    params: Value,
    descendants: bool,
}

fn app_server_config() -> Config {
    Config {
        capabilities: Some(InitializeCapabilities {
            experimental_api: true,
            ..InitializeCapabilities::default()
        }),
        ..Config::default()
    }
}

pub fn list(args: &ArgMatches) -> Result<Output> {
    let project = parse_project(args)?;
    let parent_thread_id = parse_parent_thread_id(args)?;
    let plan = build_list_plan(&project, parent_thread_id, args)?;
    let workdir = NeutralWorkdir::new()?;
    let mut cmd = codex_stdio_command(crate::harnesses::codex::NAME);
    cmd.current_dir(workdir.path());
    let response = list_with_command(
        cmd,
        super::super::with_frame_limit(args, app_server_config())?,
        &project,
        parent_thread_id,
        plan.descendants,
        plan.params,
    )?;
    Ok(Output::Json(response))
}

fn list_with_command(
    command: Command,
    config: Config,
    project: &Path,
    parent_thread_id: &str,
    descendants: bool,
    params: Value,
) -> Result<Value> {
    with_app_server(command, config, |client| {
        let parent_raw = client.request_raw(
            "thread/read",
            Some(json!({
                "threadId": parent_thread_id,
                "includeTurns": false,
            })),
        )?;
        validate_parent_read(project, parent_thread_id, &parent_raw)?;

        let list_raw = client.request_raw("thread/list", Some(params))?;
        validate_subagents_response(
            project,
            parent_thread_id,
            descendants,
            list_raw,
            |ancestor_id| read_ancestor_parent(client, ancestor_id),
        )
    })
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

fn parse_parent_thread_id(args: &ArgMatches) -> Result<&str> {
    let id = args
        .get_one::<String>("PARENT_THREAD_ID")
        .ok_or("missing parent thread ID")?;
    if !valid_thread_id(id) {
        return Err("expected exact lowercase UUID parent thread ID".into());
    }
    Ok(id.as_str())
}

fn build_list_plan(project: &Path, parent_thread_id: &str, args: &ArgMatches) -> Result<QueryPlan> {
    let project_str = project
        .to_str()
        .ok_or("expected UTF-8 --project path")?
        .to_owned();
    let descendants = args.get_flag("descendants");
    let mut map = Map::new();
    map.insert("cwd".into(), Value::String(project_str));
    if descendants {
        map.insert(
            "ancestorThreadId".into(),
            Value::String(parent_thread_id.to_owned()),
        );
    } else {
        map.insert(
            "parentThreadId".into(),
            Value::String(parent_thread_id.to_owned()),
        );
    }

    if let Some(raw_limit) = args.get_one::<String>("limit") {
        let limit: u32 = raw_limit
            .parse()
            .map_err(|_| "expected positive integer for --limit")?;
        if limit == 0 {
            return Err("expected positive integer for --limit".into());
        }
        map.insert("limit".into(), json!(limit));
    }

    if let Some(cursor) = args.get_one::<String>("cursor") {
        if cursor.is_empty() || cursor.chars().any(char::is_control) {
            return Err("expected non-empty --cursor without control characters".into());
        }
        map.insert("cursor".into(), Value::String(cursor.clone()));
    }

    if let Some(sort_key) = args.get_one::<String>("sort-key") {
        map.insert("sortKey".into(), Value::String(sort_key.clone()));
    }

    if let Some(sort_direction) = args.get_one::<String>("sort-direction") {
        map.insert(
            "sortDirection".into(),
            Value::String(sort_direction.clone()),
        );
    }

    if let Some(kinds) = args.get_many::<String>("source-kind") {
        let list: Vec<Value> = kinds.cloned().map(Value::String).collect();
        if !list.is_empty() {
            map.insert("sourceKinds".into(), Value::Array(list));
        }
    }

    if let Some(search) = args.get_one::<String>("search") {
        if search.trim().is_empty() || search.chars().any(char::is_control) {
            return Err("expected non-empty --search without control characters".into());
        }
        map.insert("searchTerm".into(), Value::String(search.clone()));
    }

    if args.get_flag("archived") {
        map.insert("archived".into(), Value::Bool(true));
    }

    Ok(QueryPlan {
        params: Value::Object(map),
        descendants,
    })
}

fn validate_parent_read(
    expected_project: &Path,
    expected_parent_id: &str,
    response: &Value,
) -> Result<()> {
    let thread = response
        .get("thread")
        .and_then(Value::as_object)
        .ok_or("app-server thread/read response missing `thread` object")?;
    let actual_id = thread
        .get("id")
        .and_then(Value::as_str)
        .ok_or("app-server thread/read response missing `thread.id`")?;
    if actual_id != expected_parent_id {
        return Err("app-server returned a mismatched parent thread ID".into());
    }
    let cwd = thread
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or("app-server thread/read response missing `thread.cwd`")?;
    if !super::super::same_project(expected_project, cwd) {
        return Err("parent thread does not belong to the requested project".into());
    }
    Ok(())
}

fn validate_subagent_source(thread: &Map<String, Value>, recorded_parent_id: &str) -> Result<()> {
    let source = thread
        .get("source")
        .and_then(Value::as_object)
        .ok_or("app-server returned a non-subagent thread")?;
    let subagent = source
        .get("subAgent")
        .ok_or("app-server returned a non-subagent thread")?;
    if let Some(sub_obj) = subagent.as_object()
        && let Some(spawn) = sub_obj.get("thread_spawn")
    {
        let spawn_parent = spawn
            .as_object()
            .and_then(|obj| obj.get("parent_thread_id"))
            .and_then(Value::as_str)
            .ok_or("app-server subagent `thread_spawn` source missing `parent_thread_id`")?;
        if spawn_parent != recorded_parent_id {
            return Err(
                "app-server subagent `source` parent does not match `parentThreadId`".into(),
            );
        }
    }
    Ok(())
}

fn read_ancestor_parent(client: &mut AppServerClient, ancestor_id: &str) -> Result<Option<String>> {
    let raw = client.request_raw(
        "thread/read",
        Some(json!({
            "threadId": ancestor_id,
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
    if actual_id != ancestor_id {
        return Err("app-server returned a mismatched ancestor thread ID".into());
    }
    match thread.get("parentThreadId") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(parent_id)) => {
            if !valid_thread_id(parent_id) {
                return Err(
                    "app-server returned an ancestor thread with invalid `parentThreadId`".into(),
                );
            }
            if parent_id == ancestor_id {
                return Err("app-server returned a self-parented ancestor thread".into());
            }
            validate_subagent_source(thread, parent_id)?;
            Ok(Some(parent_id.clone()))
        }
        Some(_) => {
            Err("app-server returned an ancestor thread with invalid `parentThreadId`".into())
        }
    }
}

fn validate_subagents_response<F>(
    expected_project: &Path,
    expected_parent_id: &str,
    descendants: bool,
    response: Value,
    mut resolve_parent: F,
) -> Result<Value>
where
    F: FnMut(&str) -> Result<Option<String>>,
{
    let data = response
        .get("data")
        .and_then(Value::as_array)
        .ok_or("app-server thread/list response missing `data` array")?;

    let mut parent_by_id: HashMap<&str, &str> = HashMap::with_capacity(data.len());
    let mut paths_by_id: HashMap<&str, Vec<Option<&str>>> = HashMap::with_capacity(data.len());
    for entry in data {
        let thread = entry
            .as_object()
            .ok_or("app-server thread/list entry must be an object")?;
        let id = thread
            .get("id")
            .and_then(Value::as_str)
            .ok_or("app-server thread/list entry missing `id`")?;
        if !valid_thread_id(id) {
            return Err("app-server returned a subagent thread with invalid `id`".into());
        }
        if id == expected_parent_id {
            return Err("app-server returned the parent thread as its own subagent".into());
        }

        let cwd = thread
            .get("cwd")
            .and_then(Value::as_str)
            .ok_or("app-server thread/list entry missing `cwd`")?;
        if !super::super::same_project(expected_project, cwd) {
            return Err(
                "app-server returned a subagent thread outside the requested project".into(),
            );
        }

        let parent_id = thread
            .get("parentThreadId")
            .and_then(Value::as_str)
            .ok_or("app-server returned a subagent thread missing `parentThreadId`")?;
        if !valid_thread_id(parent_id) {
            return Err(
                "app-server returned a subagent thread with invalid `parentThreadId`".into(),
            );
        }
        if parent_id == id {
            return Err("app-server returned a self-parented subagent thread".into());
        }
        if !descendants && parent_id != expected_parent_id {
            return Err(
                "app-server returned a subagent thread with mismatched `parentThreadId`".into(),
            );
        }

        validate_subagent_source(thread, parent_id)?;

        let rollout_path = match thread.get("path") {
            None | Some(Value::Null) => None,
            Some(Value::String(p)) if !p.is_empty() => Some(p.as_str()),
            Some(_) => {
                return Err("app-server returned a subagent thread with invalid `path`".into());
            }
        };

        if let Some(&prev_parent) = parent_by_id.get(id) {
            if prev_parent != parent_id {
                return Err(
                    "app-server returned duplicate subagent thread ID with conflicting `parentThreadId`"
                        .into(),
                );
            }
            let prev_paths = paths_by_id.get_mut(id).expect("tracked paths for seen id");
            let Some(cur_path) = rollout_path else {
                return Err("app-server returned duplicate subagent thread IDs".into());
            };
            if prev_paths.iter().any(|p| p.is_none() || *p == Some(cur_path)) {
                return Err("app-server returned duplicate subagent thread IDs".into());
            }
            prev_paths.push(Some(cur_path));
        } else {
            parent_by_id.insert(id, parent_id);
            paths_by_id.insert(id, vec![rollout_path]);
        }
    }

    if descendants {
        let mut resolved_ancestors: HashMap<String, Option<String>> = HashMap::new();
        for &id in parent_by_id.keys() {
            let mut current = id.to_owned();
            let mut visited: HashSet<String> = HashSet::new();
            let mut depth = 0usize;
            loop {
                if !visited.insert(current.clone()) {
                    return Err("app-server returned a cyclic subagent parent chain".into());
                }
                depth += 1;
                if depth > MAX_ANCESTOR_DEPTH {
                    return Err(
                        "app-server returned a subagent ancestor chain exceeding maximum depth"
                            .into(),
                    );
                }
                let next_parent = if let Some(&p) = parent_by_id.get(current.as_str()) {
                    Some(p.to_owned())
                } else if let Some(cached) = resolved_ancestors.get(&current) {
                    cached.clone()
                } else {
                    let resolved = resolve_parent(&current).map_err(|_| {
                        "app-server returned a subagent thread without a valid ancestor chain to the requested parent"
                    })?;
                    resolved_ancestors.insert(current.clone(), resolved.clone());
                    resolved
                };
                let Some(next_parent) = next_parent else {
                    return Err(
                        "app-server returned a subagent thread without a valid ancestor chain to the requested parent"
                            .into(),
                    );
                };
                if next_parent == expected_parent_id {
                    break;
                }
                current = next_parent;
            }
        }
    }

    Ok(response)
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

    fn parser() -> clap::Command {
        super::super::BINDINGS
            .iter()
            .find(|op| op.name == "subagents.protocol.list")
            .unwrap()
            .contract
            .unwrap()
            .parser()
    }

    fn sample_parent(id: &str, cwd: &Path) -> Value {
        json!({
            "id": id,
            "parentThreadId": null,
            "preview": "parent prompt",
            "ephemeral": false,
            "modelProvider": "local",
            "createdAt": 1700000000,
            "updatedAt": 1700000001,
            "status": { "type": "notLoaded" },
            "cwd": cwd.to_str().unwrap(),
            "cliVersion": "0.179.0",
            "source": "appServer",
            "agentNickname": null,
            "agentRole": null,
            "turns": []
        })
    }

    fn sample_subagent(id: &str, parent_id: &str, cwd: &Path, depth: u32) -> Value {
        json!({
            "id": id,
            "parentThreadId": parent_id,
            "preview": "worker task",
            "ephemeral": false,
            "modelProvider": "local",
            "createdAt": 1700000010,
            "updatedAt": 1700000011,
            "status": { "type": "notLoaded" },
            "cwd": cwd.to_str().unwrap(),
            "cliVersion": "0.179.0",
            "source": {
                "subAgent": {
                    "thread_spawn": {
                        "parent_thread_id": parent_id,
                        "depth": depth,
                        "agent_path": null,
                        "agent_nickname": "Scout",
                        "agent_role": "worker"
                    }
                }
            },
            "agentNickname": "Scout",
            "agentRole": "worker",
            "turns": []
        })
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
            ..app_server_config()
        }
    }

    #[test]
    fn contract_requires_project_and_parent_id_and_builds_params() {
        let cmd = parser();
        let parent = "019a1234-5678-7abc-8def-012345678900";
        assert!(
            cmd.clone()
                .try_get_matches_from(["app-server subagents list"])
                .is_err()
        );
        assert!(
            cmd.clone()
                .try_get_matches_from(["app-server subagents list", parent])
                .is_err()
        );
        assert!(
            cmd.clone()
                .try_get_matches_from(["app-server subagents list", "--project", "/tmp"])
                .is_err()
        );

        let dir = TempDir::new("codex-subagents-params");
        let proj = dir.path().to_str().unwrap();

        let direct = cmd
            .clone()
            .try_get_matches_from(["app-server subagents list", "--project", proj, parent])
            .unwrap();
        let plan = build_list_plan(dir.path(), parent, &direct).unwrap();
        assert!(!plan.descendants);
        assert_eq!(
            plan.params,
            json!({
                "cwd": proj,
                "parentThreadId": parent,
            })
        );

        let desc = cmd
            .clone()
            .try_get_matches_from([
                "app-server subagents list",
                "--project",
                proj,
                parent,
                "--descendants",
                "--limit",
                "5",
                "--cursor",
                "cur-1",
                "--sort-key",
                "created_at",
                "--sort-direction",
                "asc",
                "--source-kind",
                "subAgentThreadSpawn",
                "--source-kind",
                "subAgentReview",
                "--search",
                "worker",
                "--archived",
            ])
            .unwrap();
        let plan = build_list_plan(dir.path(), parent, &desc).unwrap();
        assert!(plan.descendants);
        assert_eq!(
            plan.params,
            json!({
                "cwd": proj,
                "ancestorThreadId": parent,
                "limit": 5,
                "cursor": "cur-1",
                "sortKey": "created_at",
                "sortDirection": "asc",
                "sourceKinds": ["subAgentThreadSpawn", "subAgentReview"],
                "searchTerm": "worker",
                "archived": true,
            })
        );

        // Non-subagent source kinds are rejected by the parser.
        assert!(
            cmd.clone()
                .try_get_matches_from([
                    "app-server subagents list",
                    "--project",
                    proj,
                    parent,
                    "--source-kind",
                    "cli",
                ])
                .is_err()
        );

        // Invalid parent UUIDs and bad option values are rejected.
        for bad_parent in [
            "not-a-uuid",
            "019A1234-5678-7ABC-8DEF-012345678900",
            "019a1234",
        ] {
            let m = cmd
                .clone()
                .try_get_matches_from(["app-server subagents list", "--project", proj, bad_parent])
                .unwrap();
            assert!(parse_parent_thread_id(&m).is_err());
        }
        for bad_opt in [
            vec!["--limit", "0"],
            vec!["--limit", "abc"],
            vec!["--cursor", ""],
            vec!["--cursor", "bad\nline"],
            vec!["--search", "   "],
            vec!["--search", "bad\0term"],
        ] {
            let mut argv = vec!["app-server subagents list", "--project", proj, parent];
            argv.extend(bad_opt);
            let m = cmd.clone().try_get_matches_from(argv).unwrap();
            assert!(build_list_plan(dir.path(), parent, &m).is_err());
        }
    }

    #[test]
    fn validates_parent_project_and_parent_child_linkage() {
        let proj_a = TempDir::new("codex-sub-a");
        let proj_b = TempDir::new("codex-sub-b");
        let parent = "019a1234-5678-7abc-8def-012345678900";
        let other_parent = "019a1234-5678-7abc-8def-012345678901";
        let child = "019a1234-5678-7abc-8def-012345678910";
        let grandchild = "019a1234-5678-7abc-8def-012345678920";

        // Parent in another project is rejected without leaking the other project path.
        let err = validate_parent_read(
            proj_a.path(),
            parent,
            &json!({ "thread": sample_parent(parent, proj_b.path()) }),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("parent thread does not belong to the requested project"));
        assert!(!err.contains(proj_b.path().to_str().unwrap()));

        let no_resolve = |_: &str| -> Result<Option<String>> { Ok(None) };

        // Valid direct child passes and conforms to RESPONSE_SHAPE.
        let ok = validate_subagents_response(
            proj_a.path(),
            parent,
            false,
            json!({
                "data": [sample_subagent(child, parent, proj_a.path(), 1)],
                "nextCursor": null,
                "backwardsCursor": null,
            }),
            no_resolve,
        )
        .unwrap();
        assert!(RESPONSE_SHAPE.accepts(&ok));

        // Direct mode rejects child whose parentThreadId does not match.
        let err = validate_subagents_response(
            proj_a.path(),
            parent,
            false,
            json!({
                "data": [sample_subagent(child, other_parent, proj_a.path(), 1)],
                "nextCursor": null,
                "backwardsCursor": null,
            }),
            no_resolve,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("mismatched `parentThreadId`"), "{err}");

        // Rejects child outside requested project (including subdirectories and parent dirs).
        let sub_a = proj_a.path().join("subdir");
        fs::create_dir_all(&sub_a).unwrap();
        for outside in [
            proj_b.path(),
            sub_a.as_path(),
            proj_a.path().parent().unwrap(),
        ] {
            let err = validate_subagents_response(
                proj_a.path(),
                parent,
                false,
                json!({
                    "data": [sample_subagent(child, parent, outside, 1)],
                    "nextCursor": null,
                    "backwardsCursor": null,
                }),
                no_resolve,
            )
            .unwrap_err()
            .to_string();
            assert!(err.contains("outside the requested project"), "{err}");
        }

        // Rejects non-subagent source.
        let mut non_sub = sample_subagent(child, parent, proj_a.path(), 1);
        non_sub["source"] = json!("appServer");
        let err = validate_subagents_response(
            proj_a.path(),
            parent,
            false,
            json!({ "data": [non_sub], "nextCursor": null, "backwardsCursor": null }),
            no_resolve,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("non-subagent thread"), "{err}");

        // Rejects source.subAgent.thread_spawn.parent_thread_id disagreement.
        let mut mismatch_src = sample_subagent(child, parent, proj_a.path(), 1);
        mismatch_src["source"]["subAgent"]["thread_spawn"]["parent_thread_id"] =
            json!(other_parent);
        let err = validate_subagents_response(
            proj_a.path(),
            parent,
            false,
            json!({ "data": [mismatch_src], "nextCursor": null, "backwardsCursor": null }),
            no_resolve,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("does not match `parentThreadId`"), "{err}");

        // Descendants mode accepts valid parent -> child -> grandchild tree.
        let tree = validate_subagents_response(
            proj_a.path(),
            parent,
            true,
            json!({
                "data": [
                    sample_subagent(grandchild, child, proj_a.path(), 2),
                    sample_subagent(child, parent, proj_a.path(), 1),
                ],
                "nextCursor": null,
                "backwardsCursor": null,
            }),
            no_resolve,
        )
        .unwrap();
        assert!(RESPONSE_SHAPE.accepts(&tree));

        // Paginated/filtered descendants (non-null nextCursor) still reject subagents from another tree.
        let err = validate_subagents_response(
            proj_a.path(),
            parent,
            true,
            json!({
                "data": [sample_subagent(grandchild, other_parent, proj_a.path(), 2)],
                "nextCursor": "page-2",
                "backwardsCursor": null,
            }),
            no_resolve,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("valid ancestor chain"), "{err}");

        // Descendants mode resolves omitted intermediate ancestors (e.g. paginated or archived child).
        let partial = validate_subagents_response(
            proj_a.path(),
            parent,
            true,
            json!({
                "data": [sample_subagent(grandchild, child, proj_a.path(), 2)],
                "nextCursor": "page-2",
                "backwardsCursor": null,
            }),
            |id| {
                if id == child {
                    Ok(Some(parent.to_owned()))
                } else {
                    Ok(None)
                }
            },
        )
        .unwrap();
        assert!(RESPONSE_SHAPE.accepts(&partial));

        // Cyclic ancestor chain across resolved ancestors is rejected.
        let err = validate_subagents_response(
            proj_a.path(),
            parent,
            true,
            json!({
                "data": [sample_subagent(grandchild, child, proj_a.path(), 2)],
                "nextCursor": "page-2",
                "backwardsCursor": null,
            }),
            |id| {
                if id == child {
                    Ok(Some(grandchild.to_owned()))
                } else {
                    Ok(None)
                }
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("cyclic subagent parent chain"), "{err}");
    }

    #[test]
    fn allows_reverted_duplicate_ids_only_with_distinct_paths_and_consistent_scope() {
        let proj_a = TempDir::new("codex-sub-rev-a");
        let proj_b = TempDir::new("codex-sub-rev-b");
        let parent = "019a1234-5678-7abc-8def-012345678900";
        let other_parent = "019a1234-5678-7abc-8def-012345678901";
        let child = "019a1234-5678-7abc-8def-012345678910";
        let grandchild = "019a1234-5678-7abc-8def-012345678920";
        let no_resolve = |_: &str| -> Result<Option<String>> { Ok(None) };

        let mut rev1 = sample_subagent(child, parent, proj_a.path(), 1);
        rev1["path"] = json!("/tmp/codex/sessions/2026/12/20/rollout-1-child.jsonl");
        let mut rev2 = sample_subagent(child, parent, proj_a.path(), 1);
        rev2["path"] = json!("/tmp/codex/sessions/2026/12/20/rollout-2-child_rev.jsonl");

        // Distinct rollout paths for a reverted child in the same project and parent are preserved.
        let reverted_ok = validate_subagents_response(
            proj_a.path(),
            parent,
            true,
            json!({
                "data": [rev1.clone(), rev2.clone(), sample_subagent(grandchild, child, proj_a.path(), 2)],
                "nextCursor": null,
                "backwardsCursor": null,
            }),
            no_resolve,
        )
        .unwrap();
        assert!(RESPONSE_SHAPE.accepts(&reverted_ok));
        assert_eq!(reverted_ok["data"].as_array().unwrap().len(), 3);

        // Identical rollout paths for the same ID are still rejected.
        let dup_same_path = validate_subagents_response(
            proj_a.path(),
            parent,
            false,
            json!({ "data": [rev1.clone(), rev1.clone()], "nextCursor": null, "backwardsCursor": null }),
            no_resolve,
        )
        .unwrap_err()
        .to_string();
        assert!(dup_same_path.contains("duplicate subagent thread IDs"), "{dup_same_path}");

        // Duplicate IDs missing `path` are rejected.
        let dup_no_path = validate_subagents_response(
            proj_a.path(),
            parent,
            false,
            json!({
                "data": [sample_subagent(child, parent, proj_a.path(), 1), rev2.clone()],
                "nextCursor": null,
                "backwardsCursor": null,
            }),
            no_resolve,
        )
        .unwrap_err()
        .to_string();
        assert!(dup_no_path.contains("duplicate subagent thread IDs"), "{dup_no_path}");

        // Conflicting parentThreadId across duplicate IDs in --descendants mode is rejected.
        let mut rev_other_parent = sample_subagent(child, other_parent, proj_a.path(), 1);
        rev_other_parent["path"] = json!("/tmp/codex/sessions/2026/12/20/rollout-3-child.jsonl");
        let conflict_err = validate_subagents_response(
            proj_a.path(),
            parent,
            true,
            json!({ "data": [rev1.clone(), rev_other_parent], "nextCursor": null, "backwardsCursor": null }),
            no_resolve,
        )
        .unwrap_err()
        .to_string();
        assert!(conflict_err.contains("conflicting `parentThreadId`"), "{conflict_err}");

        // Duplicate ID with second row outside project is rejected.
        let mut rev_other_proj = sample_subagent(child, parent, proj_b.path(), 1);
        rev_other_proj["path"] = json!("/tmp/codex/sessions/2026/12/20/rollout-4-child.jsonl");
        let cross_err = validate_subagents_response(
            proj_a.path(),
            parent,
            false,
            json!({ "data": [rev1, rev_other_proj], "nextCursor": null, "backwardsCursor": null }),
            no_resolve,
        )
        .unwrap_err()
        .to_string();
        assert!(cross_err.contains("outside the requested project"), "{cross_err}");
    }

    #[test]
    fn mock_app_server_validates_parent_project_and_descendants() {
        let proj_a = TempDir::new("codex-sub-mock-a");
        let proj_b = TempDir::new("codex-sub-mock-b");
        let parent_a = "019a1234-5678-7abc-8def-012345678900";
        let child_a = "019a1234-5678-7abc-8def-012345678910";
        let grand_a = "019a1234-5678-7abc-8def-012345678920";
        let parent_b = "019a1234-5678-7abc-8def-012345678999";
        let child_b = "019a1234-5678-7abc-8def-01234567899a";

        let script = format!(
            r#"
import json, sys
proj_a = {proj_a:?}
proj_b = {proj_b:?}
parent_a = {parent_a:?}
child_a = {child_a:?}
grand_a = {grand_a:?}
parent_b = {parent_b:?}
child_b = {child_b:?}

def mk_thread(tid, cwd, parent=None, depth=0):
    source = "appServer" if parent is None else {{
        "subAgent": {{
            "thread_spawn": {{
                "parent_thread_id": parent,
                "depth": depth,
                "agent_path": None,
                "agent_nickname": "Worker",
                "agent_role": "worker",
            }}
        }}
    }}
    return {{
        "id": tid, "parentThreadId": parent, "preview": tid, "ephemeral": False,
        "modelProvider": "local", "createdAt": 1700000001, "updatedAt": 1700000002,
        "status": {{"type": "notLoaded"}}, "cwd": cwd, "cliVersion": "0.179.0",
        "source": source, "agentNickname": "Worker" if parent else None,
        "agentRole": "worker" if parent else None, "turns": []
    }}

threads = {{
    parent_a: mk_thread(parent_a, proj_a),
    child_a: mk_thread(child_a, proj_a, parent_a, 1),
    grand_a: mk_thread(grand_a, proj_a, child_a, 2),
    parent_b: mk_thread(parent_b, proj_b),
    child_b: mk_thread(child_b, proj_b, parent_b, 1),
}}

for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    if m == "initialize":
        caps = (msg.get("params") or {{}}).get("capabilities") or {{}}
        if caps.get("experimentalApi") is not True:
            print(json.dumps({{"id": msg["id"], "error": {{"code": -32600, "message": "experimentalApi required"}}}}), flush=True)
            continue
        print(json.dumps({{"id": msg["id"], "result": {{
            "userAgent": "codex/0.179.0", "codexHome": proj_a,
            "platformFamily": "unix", "platformOs": "macos"
        }}}}), flush=True)
    elif m == "initialized":
        pass
    elif m == "thread/read":
        tid = msg.get("params", {{}}).get("threadId")
        if tid in threads:
            print(json.dumps({{"id": msg["id"], "result": {{"thread": threads[tid], "readState": None}}}}), flush=True)
        else:
            print(json.dumps({{"id": msg["id"], "error": {{"code": -32600, "message": "thread not found"}}}}), flush=True)
    elif m == "thread/list":
        p = msg.get("params", {{}})
        cwd = p.get("cwd")
        if "parentThreadId" in p:
            pid = p["parentThreadId"]
            rows = [t for t in threads.values() if t["cwd"] == cwd and t["parentThreadId"] == pid]
        elif "ancestorThreadId" in p:
            aid = p["ancestorThreadId"]
            rows = []
            for t in threads.values():
                if t["cwd"] != cwd or t["parentThreadId"] is None:
                    continue
                cur = t["parentThreadId"]
                while cur is not None:
                    if cur == aid:
                        rows.append(t)
                        break
                    cur = threads.get(cur, {{}}).get("parentThreadId")
        else:
            rows = []
        print(json.dumps({{"id": msg["id"], "result": {{
            "data": rows, "readStates": None, "nextCursor": None, "backwardsCursor": None
        }}}}), flush=True)
"#,
            proj_a = proj_a.path().to_str().unwrap(),
            proj_b = proj_b.path().to_str().unwrap(),
            parent_a = parent_a,
            child_a = child_a,
            grand_a = grand_a,
            parent_b = parent_b,
            child_b = child_b,
        );

        let direct = list_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            parent_a,
            false,
            json!({ "cwd": proj_a.path().to_str().unwrap(), "parentThreadId": parent_a }),
        )
        .unwrap();
        assert!(RESPONSE_SHAPE.accepts(&direct));
        assert_eq!(direct["data"].as_array().unwrap().len(), 1);
        assert_eq!(direct["data"][0]["id"], child_a);
        assert_eq!(direct["data"][0]["parentThreadId"], parent_a);

        let all_desc = list_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            parent_a,
            true,
            json!({ "cwd": proj_a.path().to_str().unwrap(), "ancestorThreadId": parent_a }),
        )
        .unwrap();
        assert!(RESPONSE_SHAPE.accepts(&all_desc));
        let desc_ids: HashSet<&str> = all_desc["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap())
            .collect();
        assert_eq!(desc_ids, HashSet::from([child_a, grand_a]));

        // Cross-project parent query fails before returning an empty list.
        let cross_err = list_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            parent_b,
            false,
            json!({ "cwd": proj_a.path().to_str().unwrap(), "parentThreadId": parent_b }),
        )
        .unwrap_err()
        .to_string();
        assert!(cross_err.contains("parent thread does not belong to the requested project"));

        // Non-existent parent fails cleanly.
        let missing_err = list_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            "019a1234-5678-7abc-8def-0123456789ff",
            false,
            json!({
                "cwd": proj_a.path().to_str().unwrap(),
                "parentThreadId": "019a1234-5678-7abc-8def-0123456789ff"
            }),
        )
        .unwrap_err()
        .to_string();
        assert!(missing_err.contains("thread not found"));
    }

    #[test]
    fn mock_app_server_verifies_paginated_and_filtered_descendants_via_thread_read() {
        let proj_a = TempDir::new("codex-sub-page-a");
        let parent_a = "019a1234-5678-7abc-8def-012345678900";
        let child_a = "019a1234-5678-7abc-8def-012345678910";
        let grand_a = "019a1234-5678-7abc-8def-012345678920";
        let other_parent = "019a1234-5678-7abc-8def-012345678930";
        let other_child = "019a1234-5678-7abc-8def-012345678940";

        let script = format!(
            r#"
import json, sys
proj_a = {proj_a:?}
parent_a = {parent_a:?}
child_a = {child_a:?}
grand_a = {grand_a:?}
other_parent = {other_parent:?}
other_child = {other_child:?}

def mk_thread(tid, cwd, parent=None, depth=0):
    source = "appServer" if parent is None else {{
        "subAgent": {{
            "thread_spawn": {{
                "parent_thread_id": parent,
                "depth": depth,
                "agent_path": None,
                "agent_nickname": "Worker",
                "agent_role": "worker",
            }}
        }}
    }}
    return {{
        "id": tid, "parentThreadId": parent, "preview": tid, "ephemeral": False,
        "modelProvider": "local", "createdAt": 1700000001, "updatedAt": 1700000002,
        "status": {{"type": "notLoaded"}}, "cwd": cwd, "cliVersion": "0.179.0",
        "source": source, "agentNickname": "Worker" if parent else None,
        "agentRole": "worker" if parent else None, "turns": []
    }}

threads = {{
    parent_a: mk_thread(parent_a, proj_a),
    child_a: mk_thread(child_a, proj_a, parent_a, 1),
    grand_a: mk_thread(grand_a, proj_a, child_a, 2),
    other_parent: mk_thread(other_parent, proj_a),
    other_child: mk_thread(other_child, proj_a, other_parent, 1),
}}

for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({{"id": msg["id"], "result": {{
            "userAgent": "codex/0.179.0", "codexHome": proj_a,
            "platformFamily": "unix", "platformOs": "macos"
        }}}}), flush=True)
    elif m == "initialized":
        pass
    elif m == "thread/read":
        tid = msg.get("params", {{}}).get("threadId")
        if tid in threads:
            print(json.dumps({{"id": msg["id"], "result": {{"thread": threads[tid], "readState": None}}}}), flush=True)
        else:
            print(json.dumps({{"id": msg["id"], "error": {{"code": -32600, "message": "thread not found"}}}}), flush=True)
    elif m == "thread/list":
        p = msg.get("params", {{}})
        if p.get("searchTerm") == "leak":
            rows = [threads[other_child]]
        else:
            # Paginated single-row page containing only grandchild (child omitted).
            rows = [threads[grand_a]]
        print(json.dumps({{"id": msg["id"], "result": {{
            "data": rows, "readStates": None, "nextCursor": "cur-next", "backwardsCursor": None
        }}}}), flush=True)
"#,
            proj_a = proj_a.path().to_str().unwrap(),
            parent_a = parent_a,
            child_a = child_a,
            grand_a = grand_a,
            other_parent = other_parent,
            other_child = other_child,
        );

        // Valid paginated grandchild page resolves child_a -> parent_a via thread/read and succeeds.
        let paged_ok = list_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            parent_a,
            true,
            json!({
                "cwd": proj_a.path().to_str().unwrap(),
                "ancestorThreadId": parent_a,
                "limit": 1
            }),
        )
        .unwrap();
        assert!(RESPONSE_SHAPE.accepts(&paged_ok));
        assert_eq!(paged_ok["data"].as_array().unwrap().len(), 1);
        assert_eq!(paged_ok["data"][0]["id"], grand_a);

        // Filtered/paginated response leaking a subagent from another parent in the same project MUST fail.
        let leak_err = list_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            parent_a,
            true,
            json!({
                "cwd": proj_a.path().to_str().unwrap(),
                "ancestorThreadId": parent_a,
                "limit": 1,
                "searchTerm": "leak"
            }),
        )
        .unwrap_err()
        .to_string();
        assert!(leak_err.contains("valid ancestor chain"), "{leak_err}");
    }
}
