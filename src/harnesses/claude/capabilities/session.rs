use super::native;
use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};
use serde_json::Value;
use std::process::Command;

pub const LIST: Operation = Operation::new(
    "list",
    "[--all]  Print native session records as JSON",
    "claude agents --help · --json",
    &[Implementation::native(Target::Global(|args| {
        let all = match args {
            [] => false,
            [flag] if flag == "--all" => true,
            _ => return Err("expected instances [--all]".into()),
        };
        Ok(Output::Json(Value::Array(records(all)?)))
    }))
    .tested_on("2.1.332", "tests/claude.py", "native CLI")],
)
.bind(Contract::read(
    "instances",
    || vec![flag("all")],
    Shape::Array(&Shape::Any),
));

pub const INSPECT: Operation = Operation::new(
    "inspect",
    "ID  Print one listed session as JSON",
    "claude agents --help · --json --all",
    &[Implementation::native(Target::Session {
        include_stopped: true,
        accepts: |_| true,
        handle: |_, row| Ok(Output::Json(row)),
    })
    .tested_on("2.1.332", "tests/claude.py", "native CLI")],
)
.bind(Contract::read(
    "inspect session",
    || vec![positional("ID")],
    Shape::Object(&[]),
));

pub const LOGS: Operation = Operation::new(
    "logs",
    "ID  Print recent background session output",
    "claude logs --help",
    &[Implementation::native(Target::Session {
        include_stopped: true,
        accepts: background,
        handle: |args, _| native_session("logs", args),
    })
    .tested_on("2.1.332", "tests/claude.py", "background session")],
)
.bind(Contract {
    path: "logs",
    args: || vec![positional("ID")],
    effect: Effect::Read,
    response: Response::Native("text"),
});
pub const ATTACH: Operation = Operation::new(
    "attach",
    "ID  Open a background session in this terminal",
    "claude attach --help",
    &[Implementation::native(Target::Session {
        include_stopped: true,
        accepts: background,
        handle: |args, _| native_session("attach", args),
    })
    .tested_on("2.1.332", "tests/claude.py", "background session")],
)
.bind(Contract {
    path: "attach",
    args: || vec![positional("ID")],
    effect: Effect::Attach,
    response: Response::Native("terminal"),
});
pub const STOP: Operation = Operation::new(
    "stop",
    "ID  Stop a background session",
    "claude stop --help · /stop",
    &[Implementation::native(Target::Session {
        include_stopped: false,
        accepts: running,
        handle: |args, _| native_session("stop", args),
    })
    .tested_on("2.1.332", "tests/claude.py", "background session")],
)
.bind(Contract {
    path: "stop",
    args: || vec![positional("ID")],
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
    lookup(&records(all)?, id)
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
    if id.is_empty() || id.starts_with('-') {
        return Err("expected a session id".into());
    }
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
const fn sdk_impl(handle: fn(&clap::ArgMatches) -> Result<Output>) -> Implementation {
    Implementation {
        id: "sdk",
        interface: "Claude Agent SDK 0.3.332 via Node",
        custom: false,
        target: Target::Library(handle),
        tested: None,
    }
    .tested_on(
        "2.1.332",
        "tests/sdk.py",
        "SDK 0.3.332 local project transcripts",
    )
}
const SDK_LIST: &[Implementation] = &[sdk_impl(crate::harnesses::claude::interfaces::sdk::list)];
const SDK_INFO: &[Implementation] = &[sdk_impl(crate::harnesses::claude::interfaces::sdk::info)];
const SDK_MESSAGES: &[Implementation] = &[sdk_impl(
    crate::harnesses::claude::interfaces::sdk::messages,
)];
const SDK_SUBAGENTS: &[Implementation] = &[sdk_impl(
    crate::harnesses::claude::interfaces::sdk::subagents,
)];
const SDK_SUBAGENT_MESSAGES: &[Implementation] = &[sdk_impl(
    crate::harnesses::claude::interfaces::sdk::subagent_messages,
)];

fn sdk_inputs() -> Vec<clap::Arg> {
    vec![
        option("sdk", "PACKAGE_DIR").required(true),
        option("project", "DIR").required(true),
    ]
}

#[rustfmt::skip]
pub const INVENTORY:&[Operation]=&[
    Operation::discovered(
        "cli.agents",
        "Open agent view with optional directory filter and dispatch defaults",
        "claude agents --help",
    ),
    Operation::discovered(
        "cli.respawn",
        "Restart selected background sessions on the current binary",
        "claude respawn --help",
    ),
    Operation::discovered(
        "cli.rm",
        "Remove a background session and its worktree while retaining the transcript",
        "claude rm --help",
    ),
    Operation::discovered(
        "cli.daemon.run",
        "Run the background supervisor in the foreground",
        "claude daemon --help · run",
    ),
    Operation::discovered(
        "cli.daemon.status",
        "Read the supervisor process identity, version and uptime",
        "claude daemon --help · status",
    ),
    Operation::discovered(
        "cli.daemon.logs",
        "Follow the supervisor log",
        "claude daemon --help · logs",
    ),
    Operation::discovered(
        "cli.daemon.uninstall",
        "Remove the installed background service",
        "claude daemon --help · uninstall",
    ),
    Operation::discovered(
        "cli.daemon.stop",
        "Stop the supervisor and terminate background sessions",
        "claude daemon --help · stop",
    ),
    Operation::discovered(
        "cli.daemon.detach",
        "Stop the supervisor while leaving workers running",
        "claude daemon --help · stop --keep-workers",
    ),
    Operation::discovered(
        "cli.remote-control",
        "Serve local sessions to remote clients with a spawn mode and capacity",
        "claude remote-control --help",
    ),
    Operation::discovered(
        "cli.remote-control.reattach",
        "Reconnect the remote server to a previously recorded session",
        "claude remote-control --help · --continue --session-id",
    ),
    Operation::discovered(
        "cli.remote-control.interactive",
        "Start remote control alongside the interactive session",
        "claude --help · --remote-control",
    ),
    Operation::discovered(
        "interactive.command.agents",
        "Display the migration notice for subagent management",
        "/agents",
    ),
    Operation::discovered(
        "interactive.command.background",
        "Move the current foreground session into the background",
        "/background /bg",
    ),
    Operation::discovered(
        "interactive.command.branch",
        "Branch from the current conversation point",
        "/branch",
    ),
    Operation::discovered(
        "interactive.command.daemon",
        "Manage background services and routines interactively",
        "/daemon",
    ),
    Operation::discovered(
        "interactive.command.fork",
        "Start a background copy while retaining this session",
        "/fork",
    ),
    Operation::discovered(
        "interactive.command.remote-control",
        "Connect or disconnect remote access to the current session",
        "/remote-control /rc",
    ),
    Operation::discovered(
        "interactive.command.rename",
        "Rename the current conversation",
        "/rename /name",
    ),
    Operation::discovered(
        "interactive.command.resume",
        "Resume another conversation from the running client",
        "/resume /continue",
    ),
    Operation::discovered(
        "interactive.command.session",
        "Display this cloud session’s URL and QR code",
        "/session",
    ),
    export!("session.query",query,"Start an SDK query session with a prompt or message stream"),
    export!("session.startup",startup,"Pre-warm a Claude Code subprocess for a known SDK session configuration"),
    export!("session.prewarm",prewarm,"Start a parked spare Claude Code process to claim later for a session"),
    Operation::new("sessions.list","List persisted sessions for one project with optional pagination and SDK filters","@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#listSessions",SDK_LIST)
        .bind(Contract::read("session list",||{let mut args=sdk_inputs();args.extend([option("limit","COUNT"),option("offset","COUNT"),flag("include-worktrees"),flag("exclude-programmatic")]);args},Shape::Array(&SESSION_INFO))),
    Operation::new("session.info","Read persisted session metadata by ID","@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#getSessionInfo",SDK_INFO)
        .bind(Contract::read("session info",||{let mut args=sdk_inputs();args.push(positional("SESSION_ID"));args},SESSION_INFO)),
    Operation::new("session.messages","Read chronological conversation messages from a persisted session transcript","@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#getSessionMessages",SDK_MESSAGES)
        .bind(Contract::read("session messages",||{let mut args=sdk_inputs();args.extend([positional("SESSION_ID"),option("limit","COUNT"),option("offset","COUNT"),flag("include-system-messages")]);args},Shape::Array(&SESSION_MESSAGE))),
    Operation::new("session.subagents","List subagent IDs recorded under a persisted session","@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#listSubagents",SDK_SUBAGENTS)
        .bind(Contract::read("session subagents",||{let mut args=sdk_inputs();args.push(positional("SESSION_ID"));args},Shape::Array(&Shape::String))),
    Operation::new("session.subagent-messages","Read chronological conversation messages from a subagent transcript","@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#getSubagentMessages",SDK_SUBAGENT_MESSAGES)
        .bind(Contract::read("session subagent-messages",||{let mut args=sdk_inputs();args.extend([positional("SESSION_ID"),positional("AGENT_ID"),option("limit","COUNT"),option("offset","COUNT")]);args},Shape::Array(&SESSION_MESSAGE))),
    export!("session.fork",forkSession,"Fork a persisted session transcript into a new branch with fresh UUIDs"),
    export!("session.rename",renameSession,"Rename a persisted session by appending a custom-title entry"),
    export!("session.tag",tagSession,"Set or clear a tag on a persisted session"),
    export!("session.archive",archiveSession,"Mark a local session as archived without modifying its transcript"),
    export!("session.unarchive",unarchiveSession,"Clear the archived mark on a local session"),
    export!("session.delete",deleteSession,"Delete a session transcript and subagent transcripts locally or in a session store"),
    export!("session.import",importSessionToStore,"Import a local JSONL session and optional subagent transcripts into a session store (alpha)"),
    query!("session.initialization",initializationResult,"Read the cached initialization response"),
    query!("session.reinitialize",reinitialize,"Repeat initialization and redeliver outstanding control requests"),
    query!("agents.definitions",supportedAgents,"List available subagent definitions"),
    query!("session.read-file",readFile,"Read a file from the session filesystem for the remote sidebar"),
    query!("session.close",close,"Close the SDK query and terminate its process"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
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
}
