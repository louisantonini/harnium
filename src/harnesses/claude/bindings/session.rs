use super::native;
use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use serde_json::Value;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const LOGS: Binding = Binding::new(
    "logs",
    "ID  Print recent background session output",
    "claude logs --help",
    &Implementation::cli(Target::Session {
        include_stopped: true,
        accepts: background,
        handle: |args, _| native_session("logs", args),
    }),
)
.bind(Contract {
    path: "cli logs",
    args: || vec![positional("ID").help("Background session ID (from `cli agents`)")],
    effect: Effect::Read,
    response: Response::Native("text"),
});
pub const ATTACH: Binding = Binding::new(
    "attach",
    "ID  Open a background session in this terminal",
    "claude attach --help",
    &Implementation::cli(Target::Session {
        include_stopped: true,
        accepts: background,
        handle: |args, _| native_session("attach", args),
    }),
)
.bind(Contract {
    path: "cli attach",
    args: || {
        vec![positional("ID")
            .help("Background session ID to attach to in this terminal (from `cli agents`)")]
    },
    effect: Effect::Attach,
    response: Response::Native("terminal"),
});
pub const STOP: Binding = Binding::new(
    "stop",
    "ID  Stop a background session",
    "claude stop --help · /stop",
    &Implementation::cli(Target::Session {
        include_stopped: false,
        accepts: running,
        handle: |args, _| native_session("stop", args),
    }),
)
.bind(Contract {
    path: "cli stop",
    args: || {
        vec![positional("ID").help("Running background session ID to stop (from `cli agents`)")]
    },
    effect: Effect::Stop,
    response: Response::Native("native status"),
});

fn background(row: &Value) -> bool {
    row["kind"] == "background"
}
fn running(row: &Value) -> bool {
    background(row) && row["state"] != "stopped" && row["pid"].as_u64().is_some()
}

fn native_session(name: &str, args: &[String]) -> Result<Output> {
    let mut cmd = Command::new(super::NAME);
    cmd.args([name, &args[0]]);
    Ok(Output::Exec(cmd))
}

pub fn one(args: &[String], all: bool) -> Result<Value> {
    let [id] = args else {
        return Err("expected one session id".into());
    };
    validate_id(id)?;
    if session_store_provably_empty() {
        return Err("no listed session with that exact id".into());
    }
    lookup(&records(all)?, id)
}

fn validate_id(id: &str) -> Result<()> {
    if id.is_empty() || id.starts_with('-') {
        return Err("expected a session id".into());
    }
    Ok(())
}

fn session_store_provably_empty() -> bool {
    let installed = super::super::installed().ok();
    let config_dir = resolve_config_dir();
    is_session_store_provably_empty(installed.as_deref(), config_dir.as_deref())
}

fn resolve_config_dir() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(raw) => valid_non_empty_dir_var(&raw).map(PathBuf::from),
        None => {
            let home = std::env::var_os("HOME")?;
            valid_non_empty_dir_var(&home).map(|p| PathBuf::from(p).join(".claude"))
        }
    }
}

fn valid_non_empty_dir_var(raw: &OsStr) -> Option<&str> {
    let text = raw.to_str()?;
    if text.trim().is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    Some(text)
}

fn is_session_store_provably_empty(
    installed_revision: Option<&str>,
    config_dir: Option<&Path>,
) -> bool {
    if installed_revision != Some(super::TARGET) {
        return false;
    }
    let Some(dir) = config_dir else {
        return false;
    };
    match dir.symlink_metadata() {
        Err(err) if err.kind() == ErrorKind::NotFound => return true,
        Err(_) => return false,
        Ok(meta) if meta.file_type().is_symlink() => {
            if !std::fs::metadata(dir).is_ok_and(|target| target.is_dir()) {
                return false;
            }
        }
        Ok(meta) if !meta.is_dir() => return false,
        Ok(_) => {}
    }
    ["jobs", "daemon", "sessions"].into_iter().all(|entry| {
        matches!(
            dir.join(entry).symlink_metadata(),
            Err(err) if err.kind() == ErrorKind::NotFound
        )
    })
}
fn records(all: bool) -> Result<Vec<Value>> {
    let mut args = vec!["agents", "--json"];
    if all {
        args.push("--all")
    }
    let mut rows: Vec<Value> = serde_json::from_str(&native(&args)?)?;
    for row in &mut rows {
        if row["id"].is_null()
            && row["kind"] == "interactive"
            && let (Some(pid), Some(id)) = (row["pid"].as_u64(), row["sessionId"].as_str())
        {
            row["id"] = Value::String(format!("interactive:{pid}:{id}"));
        }
    }
    Ok(rows)
}

fn lookup(rows: &[Value], id: &str) -> Result<Value> {
    validate_id(id)?;
    let mut matches = rows.iter().filter(|row| row["id"].as_str() == Some(id));
    let row = matches
        .next()
        .ok_or("no listed session with that exact id")?;
    if matches.next().is_some() {
        return Err("ambiguous session id".into());
    }
    Ok(row.clone())
}

const SESSION_INFO: Shape = Shape::Object(&[
    ("sessionId", Shape::String),
    ("summary", Shape::String),
    ("lastModified", Shape::Integer),
]);
const SESSION_MESSAGE: Shape = Shape::Object(&[
    ("type", Shape::String),
    ("uuid", Shape::String),
    ("session_id", Shape::String),
    ("message", Shape::Any),
    ("parent_tool_use_id", Shape::Nullable(&Shape::String)),
    ("parent_agent_id", Shape::Nullable(&Shape::String)),
]);
pub(super) const fn sdk_impl(handle: fn(&clap::ArgMatches) -> Result<Output>) -> Implementation {
    Implementation {
        id: "sdk",
        mechanism: crate::core::Mechanism::Library,
        custom: false,
        target: Target::Library(handle),
    }
}
const SDK_LIST: &Implementation = &sdk_impl(crate::harnesses::claude::interfaces::sdk::list);
const SDK_INFO: &Implementation = &sdk_impl(crate::harnesses::claude::interfaces::sdk::info);
const SDK_MESSAGES: &Implementation =
    &sdk_impl(crate::harnesses::claude::interfaces::sdk::messages);
const SDK_SUBAGENTS: &Implementation =
    &sdk_impl(crate::harnesses::claude::interfaces::sdk::subagents);
const SDK_SUBAGENT_MESSAGES: &Implementation =
    &sdk_impl(crate::harnesses::claude::interfaces::sdk::subagent_messages);

pub(super) fn sdk_inputs() -> Vec<clap::Arg> {
    vec![
        option("sdk", "PACKAGE_DIR")
            .required(true)
            .help("Path to pinned @anthropic-ai/claude-agent-sdk package directory"),
        option("project", "DIR")
            .required(true)
            .help("Existing project directory scoping the persisted session store"),
    ]
}

fn sdk_session_id() -> clap::Arg {
    positional("SESSION_ID").help("Persisted session UUID (from `sdk listSessions`)")
}

fn sdk_limit(help: &'static str) -> clap::Arg {
    option("limit", "COUNT").help(help)
}

fn sdk_offset(help: &'static str) -> clap::Arg {
    option("offset", "COUNT").help(help)
}

pub const BINDINGS: &[Binding] = &[
    Binding::new(
        "sessions.list",
        "List persisted sessions for one project with optional pagination and SDK filters",
        concat!(
            "@anthropic-ai/claude-agent-sdk@",
            env!("CLAUDE_SDK_REVISION"),
            "/sdk.d.ts#listSessions"
        ),
        SDK_LIST,
    )
    .bind(Contract::read(
        "sdk listSessions",
        || {
            let mut args = sdk_inputs();
            args.extend([
                sdk_limit("Maximum positive number of sessions to return"),
                sdk_offset("Non-negative number of sessions to skip for pagination"),
                flag("include-worktrees").help("Include sessions from git worktrees of the project"),
                flag("exclude-programmatic").help("Exclude programmatically launched sessions"),
            ]);
            args
        },
        Shape::Array(&SESSION_INFO),
    )),
    Binding::new(
        "session.info",
        "Read persisted session metadata by ID",
        concat!(
            "@anthropic-ai/claude-agent-sdk@",
            env!("CLAUDE_SDK_REVISION"),
            "/sdk.d.ts#getSessionInfo"
        ),
        SDK_INFO,
    )
    .bind(Contract::read(
        "sdk getSessionInfo",
        || {
            let mut args = sdk_inputs();
            args.push(sdk_session_id());
            args
        },
        SESSION_INFO,
    )),
    Binding::new(
        "session.messages",
        "Read chronological conversation messages from a persisted session transcript",
        concat!(
            "@anthropic-ai/claude-agent-sdk@",
            env!("CLAUDE_SDK_REVISION"),
            "/sdk.d.ts#getSessionMessages"
        ),
        SDK_MESSAGES,
    )
    .bind(Contract::read(
        "sdk getSessionMessages",
        || {
            let mut args = sdk_inputs();
            args.extend([
                sdk_session_id(),
                sdk_limit("Maximum positive number of messages to return"),
                sdk_offset("Non-negative number of messages to skip for pagination"),
                flag("include-system-messages")
                    .help("Include system messages in the returned transcript"),
            ]);
            args
        },
        Shape::Array(&SESSION_MESSAGE),
    )),
    Binding::new(
        "session.subagents",
        "List subagent IDs recorded under a persisted session",
        concat!(
            "@anthropic-ai/claude-agent-sdk@",
            env!("CLAUDE_SDK_REVISION"),
            "/sdk.d.ts#listSubagents"
        ),
        SDK_SUBAGENTS,
    )
    .bind(Contract::read(
        "sdk listSubagents",
        || {
            let mut args = sdk_inputs();
            args.push(sdk_session_id());
            args
        },
        Shape::Array(&Shape::String),
    )),
    Binding::new(
        "session.subagent-messages",
        "Read chronological conversation messages from a subagent transcript",
        concat!(
            "@anthropic-ai/claude-agent-sdk@",
            env!("CLAUDE_SDK_REVISION"),
            "/sdk.d.ts#getSubagentMessages"
        ),
        SDK_SUBAGENT_MESSAGES,
    )
    .bind(Contract::read(
        "sdk getSubagentMessages",
        || {
            let mut args = sdk_inputs();
            args.extend([
                sdk_session_id(),
                positional("AGENT_ID").help("Subagent ID under the session (from `sdk listSubagents`)"),
                sdk_limit("Maximum positive number of messages to return"),
                sdk_offset("Non-negative number of messages to skip for pagination"),
            ]);
            args
        },
        Shape::Array(&SESSION_MESSAGE),
    )),
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(prefix: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(format!("/tmp/{prefix}-{}-{n}-{nanos}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn stopped_session_can_retain_a_pid() {
        assert!(!running(
            &json!({"state":"stopped","kind":"background","pid":123})
        ));
    }

    #[test]
    fn exact_id_required() {
        let row = json!({"id":"abc123","name":"abc"});
        let rows = std::slice::from_ref(&row);
        assert_eq!(lookup(rows, "abc123").unwrap(), row);
        for id in ["abc", "--help", ""] {
            assert!(lookup(rows, id).is_err())
        }
        assert!(lookup(&[row.clone(), row], "abc123").is_err());
    }

    #[test]
    fn empty_session_store_check_preserves_revision_and_presence_bounds() {
        let tmp = TempDir::new("claude-session-empty");
        let missing = tmp.0.join("missing");
        let empty = tmp.0.join("empty");
        fs::create_dir_all(&empty).unwrap();
        fs::write(empty.join(".claude.json"), "{}").unwrap();

        let rev = Some(super::super::TARGET);
        assert!(is_session_store_provably_empty(rev, Some(&missing)));
        assert!(is_session_store_provably_empty(rev, Some(&empty)));
        assert!(!is_session_store_provably_empty(Some("other"), Some(&empty)));
        assert!(!is_session_store_provably_empty(None, Some(&empty)));
        assert!(!is_session_store_provably_empty(rev, None));

        let file_cfg = tmp.0.join("plain.txt");
        fs::write(&file_cfg, "not-a-dir").unwrap();
        assert!(!is_session_store_provably_empty(rev, Some(&file_cfg)));

        let dangling = tmp.0.join("dangling");
        symlink(tmp.0.join("nowhere"), &dangling).unwrap();
        assert!(!is_session_store_provably_empty(rev, Some(&dangling)));

        for entry in ["jobs", "daemon", "sessions"] {
            let populated = tmp.0.join(format!("with-{entry}"));
            fs::create_dir_all(populated.join(entry)).unwrap();
            assert!(!is_session_store_provably_empty(rev, Some(&populated)));
        }
    }
}
