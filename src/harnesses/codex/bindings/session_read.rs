use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, NeutralWorkdir, codex_stdio_command,
};
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const SORT_KEYS: [&str; 3] = ["created_at", "updated_at", "recency_at"];
const SORT_DIRECTIONS: [&str; 2] = ["asc", "desc"];
const SOURCE_KINDS: [&str; 10] = [
    "cli",
    "vscode",
    "exec",
    "appServer",
    "subAgent",
    "subAgentReview",
    "subAgentCompact",
    "subAgentThreadSpawn",
    "subAgentOther",
    "unknown",
];

const THREAD: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("preview", Shape::String),
    ("ephemeral", Shape::Boolean),
    ("modelProvider", Shape::String),
    ("createdAt", Shape::Integer),
    ("updatedAt", Shape::Integer),
    ("cwd", Shape::String),
    ("cliVersion", Shape::String),
    ("turns", Shape::Array(&Shape::Any)),
]);

const THREAD_LIST_RESPONSE: Shape = Shape::Object(&[
    ("data", Shape::Array(&THREAD)),
    ("nextCursor", Shape::Nullable(&Shape::String)),
    ("backwardsCursor", Shape::Nullable(&Shape::String)),
]);

const THREAD_READ_RESPONSE: Shape = Shape::Object(&[("thread", THREAD)]);

const fn app_server_impl(handle: fn(&ArgMatches) -> Result<Output>) -> Implementation {
    Implementation {
        id: "app-server",
        mechanism: crate::core::Mechanism::Stdio,
        custom: false,
        target: Target::Library(handle),
    }
}

const APP_SERVER_LIST: &Implementation = &app_server_impl(list);
const APP_SERVER_READ: &Implementation = &app_server_impl(read);

fn list_args() -> Vec<Arg> {
    vec![
        super::project_arg(),
        super::frame_limit_arg(),
        super::limit_arg("COUNT"),
        super::cursor_arg(),
        option("sort-key", "KEY")
            .value_parser(SORT_KEYS)
            .help("Field used to sort returned threads (`created_at`, `updated_at`, or `recency_at`)"),
        option("sort-direction", "DIR")
            .value_parser(SORT_DIRECTIONS)
            .help("Sort order for returned threads (`asc` or `desc`)"),
        option("source-kind", "KIND")
            .action(ArgAction::Append)
            .value_parser(SOURCE_KINDS)
            .help("Filter by thread source kind (repeatable, e.g. cli, exec, appServer, subAgent)"),
        option("search", "TERM")
            .help("Case-sensitive substring filter on thread preview/title"),
        flag("archived")
            .help("List archived threads instead of active threads"),
        flag("all-providers")
            .help("Include threads across all model providers instead of the default provider"),
        flag("use-state-db-only").help("List indexed metadata without scanning rollout files"),
    ]
}

fn read_args() -> Vec<Arg> {
    vec![
        super::project_arg(),
        super::frame_limit_arg(),
        positional("THREAD_ID")
            .help("Target lowercase thread UUID (find via `harnctl codex app-server session list --project <DIR>`)"),
        flag("include-turns")
            .help("Include turn and item history in the thread response (metadata only if omitted)"),
    ]
}

pub const BINDINGS: &[Binding] = &[
    Binding::new(
        "session.thread.list",
        "List persisted threads for an explicit project with optional filtering, sorting, and cursor pagination",
        "app-server client->server thread/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadList",
        APP_SERVER_LIST,
    )
    .bind(Contract::read("app-server session list", list_args, THREAD_LIST_RESPONSE)),
    Binding::new(
        "session.thread.read",
        "Read a persisted thread's metadata and optionally its turns by explicit project and exact thread ID",
        "app-server client->server thread/read · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRead",
        APP_SERVER_READ,
    )
    .bind(Contract::read("app-server session read", read_args, THREAD_READ_RESPONSE)),
];

pub fn list(args: &ArgMatches) -> Result<Output> {
    let project = parse_project(args)?;
    let params = build_list_params(&project, args)?;
    let workdir = NeutralWorkdir::new()?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(workdir.path());
    let response = list_with_command(
        cmd,
        super::with_frame_limit(args, Config::default())?,
        &project,
        params,
    )?;
    Ok(Output::Json(response))
}

pub fn read(args: &ArgMatches) -> Result<Output> {
    let project = parse_project(args)?;
    let thread_id = parse_thread_id(args)?;
    let include_turns = args.get_flag("include-turns");
    let workdir = NeutralWorkdir::new()?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(workdir.path());
    let response = read_with_command(
        cmd,
        super::with_frame_limit(args, Config::default())?,
        &project,
        thread_id,
        include_turns,
    )?;
    Ok(Output::Json(response))
}

fn list_with_command(
    command: Command,
    config: Config,
    project: &Path,
    params: Value,
) -> Result<Value> {
    with_app_server(command, config, |client| {
        let raw = client.request_raw("thread/list", Some(params))?;
        validate_list_response(project, raw)
    })
}

fn read_with_command(
    command: Command,
    config: Config,
    project: &Path,
    thread_id: &str,
    include_turns: bool,
) -> Result<Value> {
    with_app_server(command, config, |client| {
        if include_turns {
            let meta_raw = client.request_raw(
                "thread/read",
                Some(json!({
                    "threadId": thread_id,
                    "includeTurns": false,
                })),
            )?;
            validate_read_response(project, thread_id, meta_raw)?;
        }
        let raw = client.request_raw(
            "thread/read",
            Some(json!({
                "threadId": thread_id,
                "includeTurns": include_turns,
            })),
        )?;
        validate_read_response(project, thread_id, raw)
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

fn parse_thread_id(args: &ArgMatches) -> Result<&str> {
    let id = args
        .get_one::<String>("THREAD_ID")
        .ok_or("missing thread ID")?;
    if !valid_thread_id(id) {
        return Err("expected exact lowercase UUID thread ID".into());
    }
    Ok(id.as_str())
}

fn build_list_params(project: &Path, args: &ArgMatches) -> Result<Value> {
    let project_str = project
        .to_str()
        .ok_or("expected UTF-8 --project path")?
        .to_owned();
    let mut map = Map::new();
    map.insert("cwd".into(), Value::String(project_str));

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

    if args.get_flag("use-state-db-only") {
        map.insert("useStateDbOnly".into(), Value::Bool(true));
    }

    if args.get_flag("all-providers") {
        map.insert("modelProviders".into(), Value::Array(Vec::new()));
    }

    Ok(Value::Object(map))
}

fn validate_list_response(expected_project: &Path, response: Value) -> Result<Value> {
    let data = response
        .get("data")
        .and_then(Value::as_array)
        .ok_or("app-server thread/list response missing `data` array")?;
    for thread in data {
        let cwd = thread
            .get("cwd")
            .and_then(Value::as_str)
            .ok_or("app-server thread/list entry missing `cwd`")?;
        if !super::same_project(expected_project, cwd) {
            return Err("app-server returned a thread outside the requested project".into());
        }
    }
    Ok(response)
}

fn validate_read_response(
    expected_project: &Path,
    expected_thread_id: &str,
    response: Value,
) -> Result<Value> {
    let thread = response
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

    fn list_parser() -> clap::Command {
        BINDINGS
            .iter()
            .find(|op| op.name == "session.thread.list")
            .unwrap()
            .contract
            .unwrap()
            .parser()
    }

    fn read_parser() -> clap::Command {
        BINDINGS
            .iter()
            .find(|op| op.name == "session.thread.read")
            .unwrap()
            .contract
            .unwrap()
            .parser()
    }

    fn sample_thread(id: &str, cwd: &Path) -> Value {
        json!({
            "id": id,
            "preview": "hello",
            "ephemeral": false,
            "modelProvider": "local",
            "createdAt": 1700000000,
            "updatedAt": 1700000001,
            "status": { "type": "notLoaded" },
            "cwd": cwd.to_str().unwrap(),
            "cliVersion": "0.179.0",
            "source": "appServer",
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
            ..Config::default()
        }
    }

    #[test]
    fn validates_exact_lowercase_uuid_thread_ids() {
        assert!(valid_thread_id("019a1234-5678-7abc-8def-0123456789ab"));
        for bad in [
            "",
            "019a1234",
            "019A1234-5678-7ABC-8DEF-0123456789AB",
            "019a1234-5678-7abc-8def-0123456789ag",
            "019a123456787abc8def0123456789ab",
            "-019a1234-5678-7abc-8def-0123456789ab",
            "019a1234-5678-7abc-8def-0123456789ab ",
            "../019a1234-5678-7abc-8def-0123456789ab",
        ] {
            assert!(!valid_thread_id(bad), "expected {bad:?} to be rejected");
        }
    }

    #[test]
    fn list_contract_requires_project_and_builds_params() {
        let parser = list_parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from(["app-server session list"])
                .is_err()
        );

        let dir = TempDir::new("codex-list-params");
        let proj = dir.path().to_str().unwrap();

        let minimal = parser
            .clone()
            .try_get_matches_from(["app-server session list", "--project", proj])
            .unwrap();
        assert_eq!(
            build_list_params(dir.path(), &minimal).unwrap(),
            json!({ "cwd": proj })
        );

        let full = parser
            .clone()
            .try_get_matches_from([
                "app-server session list",
                "--project",
                proj,
                "--limit",
                "10",
                "--cursor",
                "opaque-1",
                "--sort-key",
                "updated_at",
                "--sort-direction",
                "asc",
                "--source-kind",
                "cli",
                "--source-kind",
                "exec",
                "--search",
                "hello",
                "--archived",
                "--all-providers",
            ])
            .unwrap();
        assert_eq!(
            build_list_params(dir.path(), &full).unwrap(),
            json!({
                "cwd": proj,
                "limit": 10,
                "cursor": "opaque-1",
                "sortKey": "updated_at",
                "sortDirection": "asc",
                "sourceKinds": ["cli", "exec"],
                "searchTerm": "hello",
                "archived": true,
                "modelProviders": []
            })
        );

        for bad in [
            vec!["--limit", "0"],
            vec!["--limit=-1"],
            vec!["--limit", "abc"],
            vec!["--cursor", ""],
            vec!["--cursor", "bad\nline"],
            vec!["--search", "   "],
            vec!["--search", "bad\0term"],
        ] {
            let mut argv = vec!["app-server session list", "--project", proj];
            argv.extend(bad);
            let matches = parser.clone().try_get_matches_from(argv).unwrap();
            assert!(build_list_params(dir.path(), &matches).is_err());
        }
    }

    #[test]
    fn read_contract_requires_project_and_exact_thread_id() {
        let parser = read_parser();
        let tid = "019a1234-5678-7abc-8def-0123456789ab";
        assert!(
            parser
                .clone()
                .try_get_matches_from(["app-server session read"])
                .is_err()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from(["app-server session read", tid])
                .is_err()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from(["app-server session read", "--project", "/tmp"])
                .is_err()
        );
        let matches = parser
            .clone()
            .try_get_matches_from([
                "app-server session read",
                "--project",
                "/tmp",
                tid,
                "--include-turns",
            ])
            .unwrap();
        assert_eq!(parse_thread_id(&matches).unwrap(), tid);
        assert!(matches.get_flag("include-turns"));

        let bad_id = parser
            .clone()
            .try_get_matches_from(["app-server session read", "--project", "/tmp", "not-a-uuid"])
            .unwrap();
        assert!(parse_thread_id(&bad_id).is_err());
    }

    #[test]
    fn parse_project_rejects_missing_and_non_directory_paths() {
        let parser = list_parser();
        let dir = TempDir::new("codex-proj-check");
        let missing = dir.path().join("does-not-exist");
        let file = dir.path().join("regular.txt");
        fs::write(&file, "x").unwrap();

        for bad in ["", missing.to_str().unwrap(), file.to_str().unwrap()] {
            let matches = parser
                .clone()
                .try_get_matches_from(["app-server session list", "--project", bad])
                .unwrap();
            assert!(parse_project(&matches).is_err());
        }
    }

    #[test]
    fn prevents_cross_project_reads_and_mismatched_thread_ids() {
        let proj_a = TempDir::new("codex-proj-a");
        let proj_b = TempDir::new("codex-proj-b");
        let tid_a = "019a1234-5678-7abc-8def-0123456789ab";
        let tid_b = "019a1234-5678-7abc-8def-0123456789ac";

        // Matching project and thread ID succeeds.
        let ok = validate_read_response(
            proj_a.path(),
            tid_a,
            json!({ "thread": sample_thread(tid_a, proj_a.path()), "readState": null }),
        );
        assert!(ok.is_ok());
        assert!(THREAD_READ_RESPONSE.accepts(&ok.unwrap()));

        // Cross-project thread is rejected without leaking the other project path.
        let err = validate_read_response(
            proj_a.path(),
            tid_b,
            json!({ "thread": sample_thread(tid_b, proj_b.path()), "readState": null }),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("does not belong to the requested project"),
            "{err}"
        );
        assert!(!err.contains(proj_b.path().to_str().unwrap()), "{err}");

        // Mismatched thread ID is rejected.
        let err = validate_read_response(
            proj_a.path(),
            tid_a,
            json!({ "thread": sample_thread(tid_b, proj_a.path()), "readState": null }),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("mismatched thread ID"), "{err}");

        // Subdirectory and parent directory are NOT the exact requested project.
        let sub_a = proj_a.path().join("nested");
        fs::create_dir_all(&sub_a).unwrap();
        for outside in [sub_a.as_path(), proj_a.path().parent().unwrap()] {
            let err = validate_read_response(
                proj_a.path(),
                tid_a,
                json!({ "thread": sample_thread(tid_a, outside), "readState": null }),
            )
            .unwrap_err()
            .to_string();
            assert!(
                err.contains("does not belong to the requested project"),
                "{err}"
            );
        }

        // List response containing a cross-project thread is rejected.
        let err = validate_list_response(
            proj_a.path(),
            json!({
                "data": [
                    sample_thread(tid_a, proj_a.path()),
                    sample_thread(tid_b, proj_b.path())
                ],
                "nextCursor": null,
                "backwardsCursor": null
            }),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("outside the requested project"), "{err}");
    }

    #[test]
    fn mock_app_server_list_and_read_enforce_project_isolation() {
        let proj_a = TempDir::new("codex-mock-a");
        let proj_b = TempDir::new("codex-mock-b");
        let tid_a = "019a1234-5678-7abc-8def-0123456789ab";
        let tid_b = "019a1234-5678-7abc-8def-0123456789ac";

        let script = format!(
            r#"
import json, sys
proj_a = {proj_a:?}
proj_b = {proj_b:?}
tid_a = {tid_a:?}
tid_b = {tid_b:?}
threads = {{
    tid_a: {{
        "id": tid_a, "preview": "alpha", "ephemeral": False, "modelProvider": "local",
        "createdAt": 1700000001, "updatedAt": 1700000002, "status": {{"type": "notLoaded"}},
        "cwd": proj_a, "cliVersion": "0.179.0", "source": "appServer", "turns": []
    }},
    tid_b: {{
        "id": tid_b, "preview": "beta", "ephemeral": False, "modelProvider": "local",
        "createdAt": 1700000003, "updatedAt": 1700000004, "status": {{"type": "notLoaded"}},
        "cwd": proj_b, "cliVersion": "0.179.0", "source": "appServer", "turns": []
    }},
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
    elif m == "thread/list":
        cwd = msg.get("params", {{}}).get("cwd")
        rows = [t for t in threads.values() if t["cwd"] == cwd]
        print(json.dumps({{"id": msg["id"], "result": {{
            "data": rows, "readStates": None, "nextCursor": None, "backwardsCursor": None
        }}}}), flush=True)
    elif m == "thread/read":
        tid = msg.get("params", {{}}).get("threadId")
        if tid in threads:
            print(json.dumps({{"id": msg["id"], "result": {{
                "thread": threads[tid], "readState": None
            }}}}), flush=True)
        else:
            print(json.dumps({{"id": msg["id"], "error": {{
                "code": -32600, "message": "thread not loaded"
            }}}}), flush=True)
"#,
            proj_a = proj_a.path().to_str().unwrap(),
            proj_b = proj_b.path().to_str().unwrap(),
            tid_a = tid_a,
            tid_b = tid_b,
        );

        let listed = list_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            json!({ "cwd": proj_a.path().to_str().unwrap() }),
        )
        .unwrap();
        assert!(THREAD_LIST_RESPONSE.accepts(&listed));
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);
        assert_eq!(listed["data"][0]["id"], tid_a);

        let read_ok = read_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            tid_a,
            false,
        )
        .unwrap();
        assert!(THREAD_READ_RESPONSE.accepts(&read_ok));
        assert_eq!(read_ok["thread"]["id"], tid_a);

        // Cross-project read of tid_b while requesting proj_a must fail.
        let cross_err = read_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            tid_b,
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(cross_err.contains("does not belong to the requested project"));

        // Non-existent thread ID returns RPC error.
        let missing_err = read_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            "019a1234-5678-7abc-8def-0123456789ff",
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(missing_err.contains("thread not loaded"));
    }

    #[test]
    fn read_include_turns_verifies_project_before_fetching_turns() {
        let proj_a = TempDir::new("codex-turns-gate-a");
        let proj_b = TempDir::new("codex-turns-gate-b");
        let tid_b = "019a1234-5678-7abc-8def-0123456789ac";

        let script = format!(
            r#"
import json, sys
proj_b = {proj_b:?}
tid_b = {tid_b:?}
for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({{"id": msg["id"], "result": {{
            "userAgent": "codex/0.179.0", "codexHome": proj_b,
            "platformFamily": "unix", "platformOs": "macos"
        }}}}), flush=True)
    elif m == "initialized":
        pass
    elif m == "thread/read":
        p = msg.get("params", {{}})
        if p.get("includeTurns"):
            print(json.dumps({{"id": msg["id"], "error": {{
                "code": -32000, "message": "should not request includeTurns before scope check"
            }}}}), flush=True)
        else:
            print(json.dumps({{"id": msg["id"], "result": {{
                "thread": {{
                    "id": tid_b, "preview": "beta", "ephemeral": False, "modelProvider": "local",
                    "createdAt": 1700000001, "updatedAt": 1700000002, "status": {{"type": "notLoaded"}},
                    "cwd": proj_b, "cliVersion": "0.179.0", "source": "appServer", "turns": []
                }},
                "readState": None
            }}}}), flush=True)
"#,
            proj_b = proj_b.path().to_str().unwrap(),
            tid_b = tid_b,
        );

        let err = read_with_command(
            mock_server(&script),
            fast_config(),
            proj_a.path(),
            tid_b,
            true,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("does not belong to the requested project"),
            "{err}"
        );
    }
}
