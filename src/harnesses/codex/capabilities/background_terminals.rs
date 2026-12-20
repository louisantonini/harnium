//! Read-only background terminal listing for a loaded thread via an explicitly targeted
//! local Codex App Server daemon socket (`0.179.0`).
//!
//! Uses only the read-only experimental App Server RPC `thread/backgroundTerminals/list`
//! over [`DaemonClient`] (with `capabilities.experimentalApi = true`).
//! Never calls `thread/resume`, never starts or terminates terminals, never auto-starts
//! a daemon, and performs no mutations.

use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::{DaemonClient, Error as DaemonError};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value, json};
use std::fmt;

pub const SELECTOR: &str = "thread/backgroundTerminals/list";

const STRING_SHAPE: Shape = Shape::String;
const INTEGER_SHAPE: Shape = Shape::Integer;
const NULLABLE_STRING: Shape = Shape::Nullable(&STRING_SHAPE);
const NULLABLE_INTEGER: Shape = Shape::Nullable(&INTEGER_SHAPE);

const TERMINAL_SHAPE: Shape = Shape::Object(&[
    ("item_id", Shape::String),
    ("process_id", Shape::String),
    ("command", Shape::String),
    ("cwd", Shape::String),
    ("os_pid", NULLABLE_INTEGER),
    ("cpu_percent", Shape::Any),
    ("rss_kb", NULLABLE_INTEGER),
]);
const TERMINALS_SHAPE: Shape = Shape::Array(&TERMINAL_SHAPE);

const DAEMON_SHAPE: Shape = Shape::Object(&[
    ("socket", Shape::String),
    ("version", Shape::String),
    ("user_agent", Shape::String),
    ("codex_home", Shape::String),
    ("platform_family", Shape::String),
    ("platform_os", Shape::String),
]);

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("terminals", TERMINALS_SHAPE),
    ("next_cursor", NULLABLE_STRING),
    ("daemon", DAEMON_SHAPE),
]);

fn arguments() -> Vec<Arg> {
    vec![
        option("socket", "PATH").required(true),
        option("thread", "THREAD_ID").required(true),
        option("cursor", "CURSOR"),
        option("limit", "LIMIT"),
    ]
}

pub const BACKGROUND_TERMINALS_LIST: Operation = Operation::new(
    "session.thread.background_terminals.list",
    "List background terminals belonging to a loaded thread on an explicitly targeted local daemon socket [experimental]",
    "app-server client->server thread/backgroundTerminals/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadBackgroundTerminalsList · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor · tui/src/slash_command.rs#SlashCommand::Ps",
    &Implementation {
        id: "daemon",
        interface: "App Server daemon socket",
        custom: false,
        target: Target::Socket(SELECTOR),
        tested: None,
    }.tested_on("0.179.0", "tests/codex_background_terminals.py", "empty terminal listing on a loaded thread in an isolated daemon"),
)
.bind(Contract::read(
    "app-server session background-terminals list",
    arguments,
    RESPONSE_SHAPE,
));

pub const OPERATIONS: &[Operation] = &[BACKGROUND_TERMINALS_LIST];

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR
}

/// Typed `ThreadBackgroundTerminal` returned by Codex App Server `0.179.0`
/// `thread/backgroundTerminals/list`.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundTerminal {
    pub item_id: String,
    pub process_id: String,
    pub command: String,
    pub cwd: String,
    pub os_pid: Option<u32>,
    pub cpu_percent: Option<f64>,
    pub rss_kb: Option<u64>,
}

impl BackgroundTerminal {
    fn from_json(value: &Value) -> std::result::Result<Self, BackgroundTerminalsError> {
        let obj = value.as_object().ok_or_else(|| {
            BackgroundTerminalsError::InvalidResponse(
                "thread/backgroundTerminals/list `data` entries must be objects".into(),
            )
        })?;
        let req_str = |key: &str| -> std::result::Result<String, BackgroundTerminalsError> {
            obj.get(key)
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .ok_or_else(|| {
                    BackgroundTerminalsError::InvalidResponse(format!(
                        "thread/backgroundTerminals/list entry missing string `{key}`"
                    ))
                })
        };
        let os_pid = match obj.get("osPid") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => {
                let raw = n.as_u64().ok_or_else(|| {
                    BackgroundTerminalsError::InvalidResponse(
                        "thread/backgroundTerminals/list `osPid` must be a non-negative integer or null"
                            .into(),
                    )
                })?;
                let pid = u32::try_from(raw).map_err(|_| {
                    BackgroundTerminalsError::InvalidResponse(
                        "thread/backgroundTerminals/list `osPid` exceeds u32 range".into(),
                    )
                })?;
                Some(pid)
            }
            Some(_) => {
                return Err(BackgroundTerminalsError::InvalidResponse(
                    "thread/backgroundTerminals/list `osPid` must be an integer or null".into(),
                ));
            }
        };
        let cpu_percent = match obj.get("cpuPercent") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => {
                let cpu = n.as_f64().filter(|v| v.is_finite()).ok_or_else(|| {
                    BackgroundTerminalsError::InvalidResponse(
                        "thread/backgroundTerminals/list `cpuPercent` must be a finite number or null"
                            .into(),
                    )
                })?;
                Some(cpu)
            }
            Some(_) => {
                return Err(BackgroundTerminalsError::InvalidResponse(
                    "thread/backgroundTerminals/list `cpuPercent` must be a number or null".into(),
                ));
            }
        };
        let rss_kb = match obj.get("rssKb") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => {
                let rss = n.as_u64().ok_or_else(|| {
                    BackgroundTerminalsError::InvalidResponse(
                        "thread/backgroundTerminals/list `rssKb` must be a non-negative integer or null"
                            .into(),
                    )
                })?;
                Some(rss)
            }
            Some(_) => {
                return Err(BackgroundTerminalsError::InvalidResponse(
                    "thread/backgroundTerminals/list `rssKb` must be an integer or null".into(),
                ));
            }
        };

        Ok(Self {
            item_id: req_str("itemId")?,
            process_id: req_str("processId")?,
            command: req_str("command")?,
            cwd: req_str("cwd")?,
            os_pid,
            cpu_percent,
            rss_kb,
        })
    }

    fn to_json(&self) -> Value {
        json!({
            "item_id": self.item_id,
            "process_id": self.process_id,
            "command": self.command,
            "cwd": self.cwd,
            "os_pid": self.os_pid,
            "cpu_percent": self.cpu_percent,
            "rss_kb": self.rss_kb,
        })
    }
}

/// Typed `ThreadBackgroundTerminalsListResponse` returned by Codex App Server `0.179.0`.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundTerminalsPage {
    pub data: Vec<BackgroundTerminal>,
    pub next_cursor: Option<String>,
}

impl BackgroundTerminalsPage {
    fn from_json(value: &Value) -> std::result::Result<Self, BackgroundTerminalsError> {
        let obj = value.as_object().ok_or_else(|| {
            BackgroundTerminalsError::InvalidResponse(
                "thread/backgroundTerminals/list result must be an object".into(),
            )
        })?;
        let raw_data = obj.get("data").and_then(Value::as_array).ok_or_else(|| {
            BackgroundTerminalsError::InvalidResponse(
                "thread/backgroundTerminals/list result missing `data` array".into(),
            )
        })?;
        let mut data = Vec::with_capacity(raw_data.len());
        for entry in raw_data {
            data.push(BackgroundTerminal::from_json(entry)?);
        }
        let next_cursor = match obj.get("nextCursor") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => {
                return Err(BackgroundTerminalsError::InvalidResponse(
                    "thread/backgroundTerminals/list `nextCursor` must be a string or null".into(),
                ));
            }
        };
        Ok(Self { data, next_cursor })
    }
}

/// Errors produced when listing background terminals over [`DaemonClient`].
#[derive(Debug)]
pub enum BackgroundTerminalsError {
    InvalidThreadId(String),
    InvalidQuery(String),
    InvalidResponse(String),
    Daemon(DaemonError),
}

impl fmt::Display for BackgroundTerminalsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidThreadId(msg) => write!(f, "invalid --thread: {msg}"),
            Self::InvalidQuery(msg) => write!(f, "{msg}"),
            Self::InvalidResponse(msg) => {
                write!(f, "invalid daemon background terminals response: {msg}")
            }
            Self::Daemon(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for BackgroundTerminalsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Daemon(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DaemonError> for BackgroundTerminalsError {
    fn from(err: DaemonError) -> Self {
        Self::Daemon(err)
    }
}

pub fn validate_thread_id(thread_id: &str) -> std::result::Result<&str, BackgroundTerminalsError> {
    if thread_id.is_empty() {
        return Err(BackgroundTerminalsError::InvalidThreadId(
            "thread ID must not be empty".into(),
        ));
    }
    if thread_id != thread_id.trim()
        || thread_id
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(BackgroundTerminalsError::InvalidThreadId(
            "thread ID must not contain whitespace or control characters".into(),
        ));
    }
    Ok(thread_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListQuery<'a> {
    pub thread_id: &'a str,
    pub cursor: Option<&'a str>,
    pub limit: Option<u32>,
}

pub fn parse_query(matches: &ArgMatches) -> Result<ListQuery<'_>> {
    let raw_thread = matches
        .get_one::<String>("thread")
        .ok_or("missing --thread THREAD_ID")?;
    let thread_id = validate_thread_id(raw_thread)?;

    let cursor = matches.get_one::<String>("cursor").map(String::as_str);
    if let Some(c) = cursor
        && (c.is_empty() || c.chars().any(|ch| ch.is_whitespace() || ch.is_control()))
    {
        return Err(BackgroundTerminalsError::InvalidQuery("invalid --cursor".into()).into());
    }

    let limit = match matches.get_one::<String>("limit") {
        None => None,
        Some(raw) => {
            let parsed = raw.parse::<u32>().map_err(|_| {
                BackgroundTerminalsError::InvalidQuery(
                    "invalid --limit: expected a positive integer".into(),
                )
            })?;
            if parsed == 0 {
                return Err(BackgroundTerminalsError::InvalidQuery(
                    "invalid --limit: must be at least 1".into(),
                )
                .into());
            }
            Some(parsed)
        }
    };

    Ok(ListQuery {
        thread_id,
        cursor,
        limit,
    })
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector != SELECTOR {
        return Err(
            format!("unsupported daemon background terminals selector `{selector}`").into(),
        );
    }
    let _ = parse_query(matches)?;
    Ok(())
}

/// Query read-only background terminals for a loaded thread over an explicit live [`DaemonClient`].
///
/// The [`DaemonClient`] must have been initialized with `experimental_api = true`.
/// Never calls `thread/resume`, never starts or stops terminals, and performs no mutations.
pub fn list_background_terminals(
    client: &mut DaemonClient,
    thread_id: &str,
    cursor: Option<&str>,
    limit: Option<u32>,
) -> std::result::Result<BackgroundTerminalsPage, BackgroundTerminalsError> {
    let thread_id = validate_thread_id(thread_id)?;
    let mut params = Map::new();
    params.insert("threadId".to_string(), Value::String(thread_id.to_owned()));
    if let Some(cursor) = cursor {
        if cursor.is_empty()
            || cursor
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return Err(BackgroundTerminalsError::InvalidQuery(
                "invalid --cursor".into(),
            ));
        }
        params.insert("cursor".to_string(), Value::String(cursor.to_owned()));
    }
    if let Some(limit) = limit {
        if limit == 0 {
            return Err(BackgroundTerminalsError::InvalidQuery(
                "invalid --limit: must be at least 1".into(),
            ));
        }
        params.insert("limit".to_string(), Value::from(limit));
    }

    let raw = client.request_raw(SELECTOR, Some(Value::Object(params)))?;
    BackgroundTerminalsPage::from_json(&raw)
}

pub fn execute(client: &mut DaemonClient, selector: &str, matches: &ArgMatches) -> Result<Output> {
    if selector != SELECTOR {
        return Err(
            format!("unsupported daemon background terminals selector `{selector}`").into(),
        );
    }
    let query = parse_query(matches)?;
    let page = list_background_terminals(client, query.thread_id, query.cursor, query.limit)?;
    let init = client.initialize_response();
    let terminals: Vec<Value> = page.data.iter().map(BackgroundTerminal::to_json).collect();
    let payload = json!({
        "thread_id": query.thread_id,
        "terminals": terminals,
        "next_cursor": page.next_cursor,
        "daemon": {
            "socket": client.socket_path().display().to_string(),
            "version": init.version,
            "user_agent": init.user_agent,
            "codex_home": init.codex_home,
            "platform_family": init.platform_family,
            "platform_os": init.platform_os,
        }
    });
    Ok(Output::Json(payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<ArgMatches> {
        Ok(BACKGROUND_TERMINALS_LIST
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server session background-terminals list")
                    .chain(args.iter().copied()),
            )?)
    }

    #[test]
    fn contract_requires_socket_and_thread_and_validates_query_options() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--socket", "/tmp/example.sock"]).is_err());
        assert!(parse(&["--thread", "thr-1"]).is_err());

        let m = parse(&["--socket", "/tmp/example.sock", "--thread", "thr-1"]).unwrap();
        assert_eq!(
            parse_query(&m).unwrap(),
            ListQuery {
                thread_id: "thr-1",
                cursor: None,
                limit: None,
            }
        );

        let m = parse(&[
            "--socket",
            "/tmp/example.sock",
            "--thread",
            "01950000-0000-7000-8000-000000000001",
            "--cursor",
            "42",
            "--limit",
            "10",
        ])
        .unwrap();
        assert_eq!(
            parse_query(&m).unwrap(),
            ListQuery {
                thread_id: "01950000-0000-7000-8000-000000000001",
                cursor: Some("42"),
                limit: Some(10),
            }
        );

        for bad_thread in ["", " ", "thr 1", "thr\n1", " thr-1"] {
            let m = parse(&["--socket", "/tmp/example.sock", "--thread", bad_thread]).unwrap();
            assert!(parse_query(&m).is_err(), "{bad_thread:?}");
        }
        for bad_limit in ["0", "abc", "", "4294967296"] {
            let m = parse(&[
                "--socket",
                "/tmp/example.sock",
                "--thread",
                "thr-1",
                "--limit",
                bad_limit,
            ])
            .unwrap();
            assert!(parse_query(&m).is_err(), "{bad_limit:?}");
        }
        let neg = parse(&[
            "--socket",
            "/tmp/example.sock",
            "--thread",
            "thr-1",
            "--limit=-1",
        ])
        .unwrap();
        assert!(parse_query(&neg).is_err());
        for bad_cursor in ["", " ", "bad cursor", "bad\ncursor"] {
            let m = parse(&[
                "--socket",
                "/tmp/example.sock",
                "--thread",
                "thr-1",
                "--cursor",
                bad_cursor,
            ])
            .unwrap();
            assert!(parse_query(&m).is_err(), "{bad_cursor:?}");
        }
    }

    #[test]
    fn page_parser_handles_populated_empty_and_malformed_responses() {
        let empty = BackgroundTerminalsPage::from_json(&json!({
            "data": [],
            "nextCursor": null,
        }))
        .unwrap();
        assert!(empty.data.is_empty());
        assert_eq!(empty.next_cursor, None);

        let populated = BackgroundTerminalsPage::from_json(&json!({
            "data": [
                {
                    "itemId": "item-1",
                    "processId": "1001",
                    "command": "npm run dev",
                    "cwd": "/tmp/project",
                    "osPid": 54321,
                    "cpuPercent": 1.25,
                    "rssKb": 8192
                },
                {
                    "itemId": "item-2",
                    "processId": "1002",
                    "command": "tail -f log",
                    "cwd": "/tmp/project",
                    "osPid": null,
                    "cpuPercent": null,
                    "rssKb": null
                }
            ],
            "nextCursor": "1002"
        }))
        .unwrap();
        assert_eq!(populated.data.len(), 2);
        assert_eq!(populated.data[0].item_id, "item-1");
        assert_eq!(populated.data[0].process_id, "1001");
        assert_eq!(populated.data[0].os_pid, Some(54321));
        assert_eq!(populated.data[0].cpu_percent, Some(1.25));
        assert_eq!(populated.data[0].rss_kb, Some(8192));
        assert_eq!(populated.data[1].os_pid, None);
        assert_eq!(populated.data[1].cpu_percent, None);
        assert_eq!(populated.data[1].rss_kb, None);
        assert_eq!(populated.next_cursor.as_deref(), Some("1002"));

        for bad in [
            json!("not-an-object"),
            json!({ "nextCursor": null }),
            json!({ "data": "not-an-array", "nextCursor": null }),
            json!({ "data": [], "nextCursor": 123 }),
            json!({ "data": ["not-an-object"], "nextCursor": null }),
            json!({
                "data": [{ "itemId": "i", "processId": "1", "command": "x" }],
                "nextCursor": null
            }),
            json!({
                "data": [{
                    "itemId": "i", "processId": "1", "command": "x", "cwd": "/tmp",
                    "osPid": -1, "cpuPercent": null, "rssKb": null
                }],
                "nextCursor": null
            }),
            json!({
                "data": [{
                    "itemId": "i", "processId": "1", "command": "x", "cwd": "/tmp",
                    "osPid": 4294967296_u64, "cpuPercent": null, "rssKb": null
                }],
                "nextCursor": null
            }),
            json!({
                "data": [{
                    "itemId": "i", "processId": "1", "command": "x", "cwd": "/tmp",
                    "osPid": null, "cpuPercent": "1.5", "rssKb": null
                }],
                "nextCursor": null
            }),
            json!({
                "data": [{
                    "itemId": "i", "processId": "1", "command": "x", "cwd": "/tmp",
                    "osPid": null, "cpuPercent": null, "rssKb": -5
                }],
                "nextCursor": null
            }),
        ] {
            assert!(BackgroundTerminalsPage::from_json(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn response_shape_accepts_expected_and_rejects_malformed() {
        let daemon = json!({
            "socket": "/tmp/daemon.sock",
            "version": "0.179.0",
            "user_agent": "codex_app_server_daemon/0.179.0",
            "codex_home": "/tmp/codex_home",
            "platform_family": "unix",
            "platform_os": "macos",
        });

        let valid_empty = json!({
            "thread_id": "thr-1",
            "terminals": [],
            "next_cursor": null,
            "daemon": daemon,
        });
        assert!(RESPONSE_SHAPE.accepts(&valid_empty));

        let valid_populated = json!({
            "thread_id": "thr-1",
            "terminals": [
                {
                    "item_id": "item-1",
                    "process_id": "1001",
                    "command": "sleep 60",
                    "cwd": "/tmp/proj",
                    "os_pid": 4242,
                    "cpu_percent": 0.25,
                    "rss_kb": 1024,
                },
                {
                    "item_id": "item-2",
                    "process_id": "1002",
                    "command": "sleep 120",
                    "cwd": "/tmp/proj",
                    "os_pid": null,
                    "cpu_percent": null,
                    "rss_kb": null,
                }
            ],
            "next_cursor": "1002",
            "daemon": daemon,
        });
        assert!(RESPONSE_SHAPE.accepts(&valid_populated));

        let bad_terminal = json!({
            "thread_id": "thr-1",
            "terminals": [{ "item_id": "item-1" }],
            "next_cursor": null,
            "daemon": daemon,
        });
        assert!(!RESPONSE_SHAPE.accepts(&bad_terminal));

        let missing_thread = json!({
            "terminals": [],
            "next_cursor": null,
            "daemon": daemon,
        });
        assert!(!RESPONSE_SHAPE.accepts(&missing_thread));
    }
}
