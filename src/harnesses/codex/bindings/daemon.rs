use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::DaemonClient;
use clap::Arg;
use serde_json::json;

const STRING_SHAPE: Shape = Shape::String;
const NULLABLE_STRING: Shape = Shape::Nullable(&STRING_SHAPE);
const THREADS_SHAPE: Shape = Shape::Array(&STRING_SHAPE);
const DAEMON_SHAPE: Shape = Shape::Object(&[
    ("socket", Shape::String),
    ("version", Shape::String),
    ("user_agent", Shape::String),
    ("codex_home", Shape::String),
    ("platform_family", Shape::String),
    ("platform_os", Shape::String),
]);
const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("threads", THREADS_SHAPE),
    ("next_cursor", NULLABLE_STRING),
    ("daemon", DAEMON_SHAPE),
]);

fn arguments() -> Vec<Arg> {
    vec![
        option("socket", "PATH")
            .required_unless_arg("codex-home")
            .conflicts_with("codex-home")
            .help("Local App Server daemon Unix socket path (find via `harnctl codex process instance list`; required unless --codex-home; conflicts with --codex-home)"),
        option("codex-home", "DIR")
            .required_unless_arg("socket")
            .help("CODEX_HOME directory containing app-server-control/app-server-control.sock (required unless --socket)"),
        super::cursor_arg(),
        super::limit_arg("LIMIT"),
    ]
}

/// Codex rust-v0.179.0 app-server-transport/src/transport/mod.rs::app_server_control_socket_path.
pub fn home_target(matches: &clap::ArgMatches) -> Result<Option<std::path::PathBuf>> {
    let Some(value) = matches.try_get_one::<String>("codex-home").ok().flatten() else {
        return Ok(None);
    };
    if value.trim().is_empty() {
        return Err("empty --codex-home".into());
    }
    let path = std::path::Path::new(value).canonicalize()?;
    let dir = path.join("app-server-control");
    if !dir.symlink_metadata()?.is_dir() {
        return Err("expected a real app-server-control directory".into());
    }
    Ok(Some(path))
}

pub const LOADED_LIST: Binding = Binding::new(
    "session.thread.loaded.list",
    "List currently loaded in-memory thread IDs via an explicit socket or the control socket under --codex-home",
    "app-server client->server thread/loaded/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadLoadedList · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket("thread/loaded/list"),
    },
)
.bind(Contract::read("app-server session loaded", arguments, RESPONSE_SHAPE));

pub const QUEUE: &str = "thread/queue/list";
const SUBMISSION: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("clientUserMessageId", Shape::String),
    (
        "input",
        Shape::Array(&Shape::Object(&[("type", Shape::String)])),
    ),
]);

const QUEUE_LIST: Binding = Binding::new(
    "session.thread.queue.list",
    "Read one page of queued inputs for an explicit thread without starting or resuming it",
    "app-server client->server thread/queue/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadQueueList",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(QUEUE),
    },
)
.bind(Contract::read(
    "app-server session queue list",
    || {
        let mut args = arguments();
        args.push(super::thread_arg());
        args
    },
    Shape::Object(&[
        ("thread_id", Shape::String),
        ("data", Shape::Array(&SUBMISSION)),
        ("next_cursor", NULLABLE_STRING),
        ("daemon", DAEMON_SHAPE),
    ]),
));

pub const BINDINGS: &[Binding] = &[LOADED_LIST, QUEUE_LIST];

pub fn parse_query(matches: &clap::ArgMatches) -> Result<(Option<&str>, Option<u32>)> {
    let cursor = matches.get_one::<String>("cursor").map(String::as_str);
    if let Some(c) = cursor
        && (c.is_empty() || c.chars().any(char::is_control))
    {
        return Err("invalid --cursor".into());
    }
    let limit = match matches.get_one::<String>("limit") {
        None => None,
        Some(raw) => {
            let parsed = raw
                .parse::<u32>()
                .map_err(|_| "invalid --limit: expected a positive integer")?;
            if parsed == 0 {
                return Err("invalid --limit: must be at least 1".into());
            }
            Some(parsed)
        }
    };
    Ok((cursor, limit))
}

pub fn execute(
    client: &mut DaemonClient,
    selector: &str,
    matches: &clap::ArgMatches,
) -> Result<Output> {
    let (cursor, limit) = parse_query(matches)?;
    let mut payload = match selector {
        "thread/loaded/list" => {
            let loaded = client.thread_loaded_list(cursor, limit)?;
            json!({"threads":loaded.data, "next_cursor":loaded.next_cursor})
        }
        QUEUE => {
            let id = super::status::parse_thread_id(matches)?;
            let page = client.request_raw(
                QUEUE,
                Some(json!({
                    "threadId": id, "cursor": cursor, "limit": limit,
                })),
            )?;
            json!({"thread_id":id, "data":page["data"], "next_cursor":page["nextCursor"]})
        }
        _ => return Err(format!("unsupported daemon selector `{selector}`").into()),
    };
    let init = client.initialize_response();
    payload["daemon"] = json!({
            "socket": client.socket_path().display().to_string(),
            "version": init.version,
            "user_agent": init.user_agent,
            "codex_home": init.codex_home,
            "platform_family": init.platform_family,
            "platform_os": init.platform_os,
    });
    Ok(Output::Json(payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<clap::ArgMatches> {
        Ok(LOADED_LIST
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server session loaded").chain(args.iter().copied()),
            )?)
    }

    #[test]
    fn contract_requires_socket_and_validates_query_options() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--codex-home", "/tmp/example"]).is_ok());
        assert!(parse(&["--codex-home", "/tmp/example", "--socket", "/tmp/other"]).is_err());

        let m = parse(&["--socket", "/tmp/example.sock"]).unwrap();
        assert_eq!(parse_query(&m).unwrap(), (None, None));

        let m = parse(&[
            "--socket",
            "/tmp/example.sock",
            "--cursor",
            "01950000-0000-7000-8000-000000000001",
            "--limit",
            "25",
        ])
        .unwrap();
        assert_eq!(
            parse_query(&m).unwrap(),
            (Some("01950000-0000-7000-8000-000000000001"), Some(25))
        );

        for bad_limit in ["0", "abc", ""] {
            let m = parse(&["--socket", "/tmp/example.sock", "--limit", bad_limit]).unwrap();
            assert!(parse_query(&m).is_err(), "{bad_limit:?}");
        }
        let neg = parse(&["--socket", "/tmp/example.sock", "--limit=-1"]).unwrap();
        assert!(parse_query(&neg).is_err());
        assert!(parse(&["--socket", "/tmp/example.sock", "--limit", "-1"]).is_err());
        for bad_cursor in ["", "bad\ncursor"] {
            let m = parse(&["--socket", "/tmp/example.sock", "--cursor", bad_cursor]).unwrap();
            assert!(parse_query(&m).is_err(), "{bad_cursor:?}");
        }
    }

    #[test]
    fn response_shape_accepts_expected_and_rejects_malformed() {
        let valid = json!({
            "threads": ["thr-1", "thr-2"],
            "next_cursor": null,
            "daemon": {
                "socket": "/tmp/daemon.sock",
                "version": "0.179.0",
                "user_agent": "harnctl/0.179.0",
                "codex_home": "/tmp/codex_home",
                "platform_family": "unix",
                "platform_os": "macos",
            }
        });
        assert!(RESPONSE_SHAPE.accepts(&valid));

        let with_cursor = json!({
            "threads": ["thr-1"],
            "next_cursor": "thr-1",
            "daemon": {
                "socket": "/tmp/daemon.sock",
                "version": "0.179.0",
                "user_agent": "harnctl/0.179.0",
                "codex_home": "/tmp/codex_home",
                "platform_family": "unix",
                "platform_os": "macos",
            }
        });
        assert!(RESPONSE_SHAPE.accepts(&with_cursor));

        let bad_threads = json!({
            "threads": [123],
            "next_cursor": null,
            "daemon": valid["daemon"],
        });
        assert!(!RESPONSE_SHAPE.accepts(&bad_threads));

        let missing_daemon = json!({
            "threads": [],
            "next_cursor": null,
        });
        assert!(!RESPONSE_SHAPE.accepts(&missing_daemon));
    }
}
