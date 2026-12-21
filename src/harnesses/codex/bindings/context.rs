//! Context operations on an explicitly targeted local daemon.
use super::{
    events::{DAEMON_SHAPE, daemon_info_json},
    status::parse_thread_id,
};
use crate::core::{Binding, Implementation, Mechanism, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::DaemonClient;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const INJECT: &str = "thread/inject_items";
const THREAD: &str = "thread/settings/update";
const TURN: &str = "turn/settings/update";
const READ: &str = "plugin/skill/read";
const CHANGED: &str = "skills/changed";

const fn daemon(method: &'static str) -> Implementation {
    Implementation {
        id: "daemon",
        mechanism: Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(method),
    }
}

fn settings() -> Arg {
    option("settings", "JSON_OBJECT")
        .required(true)
        .help("Non-empty JSON object of native settings (e.g. model, effort, serviceTier, summary)")
}

pub const BINDINGS: &[Binding] = &[
    Binding::new(
        "session.thread.inject_items",
        "Append Responses API items to model-visible history without starting a turn",
        "App Server thread/inject_items",
        &daemon(INJECT),
    )
    .bind(Contract {
        path: "app-server thread inject-items",
        args: || {
            vec![
                super::socket_arg(),
                super::thread_arg(),
                option("items", "JSON_ARRAY")
                    .required(true)
                    .help("Non-empty JSON array of Responses API items to append to thread history"),
            ]
        },
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[("daemon", DAEMON_SHAPE)])),
    }),
    Binding::new(
        "session.thread.settings.update",
        "Update native thread settings for subsequent turns (experimental)",
        "App Server thread/settings/update",
        &daemon(THREAD),
    )
    .bind(Contract {
        path: "app-server thread settings update",
        args: || {
            vec![
                super::socket_arg(),
                super::thread_arg(),
                settings().help("Non-empty JSON object of native thread settings (model, effort, summary, approvalPolicy, sandboxPolicy, cwd, etc.; excludes threadId)"),
            ]
        },
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[("daemon", DAEMON_SHAPE)])),
    }),
    Binding::new(
        "protocol.turn.settings.update",
        "Publish settings to a running turn for subsequent captures only (experimental, requires step_model_switching)",
        "App Server turn/settings/update",
        &daemon(TURN),
    )
    .bind(Contract {
        path: "app-server turn settings update",
        args: || {
            vec![
                super::socket_arg(),
                super::thread_arg(),
                option("turn", "TURN_ID")
                    .required(true)
                    .help("Active turn ID to update for subsequent captures (find via `harnctl codex app-server turn status`)"),
                settings().help("Non-empty JSON object of turn settings (model, effort, serviceTier, summary, approvalsReviewer, environments; excludes threadId/turnId)"),
            ]
        },
        effect: Effect::Edit,
        response: Response::Json(Shape::Object(&[
            ("daemon", DAEMON_SHAPE),
            ("status", Shape::String),
            ("response", Shape::Object(&[("status", Shape::String)])),
        ])),
    }),
    Binding::new(
        "protocol.plugin.skill.read",
        "Read a remote plugin skill via the daemon's authenticated catalog",
        "App Server plugin/skill/read",
        &daemon(READ),
    )
    .bind(Contract::read(
        "app-server plugin skill read",
        || {
            vec![
                super::socket_arg(),
                option("marketplace", "NAME")
                    .required(true)
                    .help("Remote marketplace name containing the plugin"),
                option("plugin", "ID")
                    .required(true)
                    .help("Remote plugin ID from the authenticated catalog"),
                option("skill", "NAME")
                    .required(true)
                    .help("Skill name within the plugin to read"),
            ]
        },
        Shape::Object(&[
            ("daemon", DAEMON_SHAPE),
            ("contents", Shape::Nullable(&Shape::String)),
            ("response", Shape::Object(&[])),
        ]),
    )),
    Binding::new(
        "protocol.skills.changed",
        "Wait for one skills/changed invalidation on an existing daemon",
        "App Server skills/changed",
        &daemon(CHANGED),
    )
    .bind(Contract {
        path: "app-server skills changed",
        args: || {
            vec![
                super::socket_arg(),
                option("timeout", "SECONDS")
                    .default_value("30")
                    .help("Maximum seconds to wait for a skills/changed notification (1..=3600)"),
            ]
        },
        effect: Effect::Observe,
        response: Response::Json(Shape::Object(&[
            ("daemon", DAEMON_SHAPE),
            ("event", Shape::String),
            ("emitted_at_ms", Shape::Nullable(&Shape::Integer)),
            ("params", Shape::Any),
            ("notification", Shape::Any),
        ])),
    }),
];

pub fn handles(selector: &str) -> bool {
    matches!(selector, INJECT | THREAD | TURN | READ | CHANGED)
}

pub enum Request {
    Call(Value),
    Watch(Duration),
}

pub fn parse(selector: &str, m: &ArgMatches) -> Result<Request> {
    let arg = |k: &str| {
        m.get_one::<String>(k)
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| format!("expected non-empty --{k}"))
    };
    arg("socket")?;
    let params = match selector {
        CHANGED => {
            let seconds = arg("timeout")?.parse::<u64>()?;
            if !(1..=3600).contains(&seconds) {
                return Err("expected --timeout between 1 and 3600 seconds".into());
            }
            return Ok(Request::Watch(Duration::from_secs(seconds)));
        }
        READ => {
            json!({"remoteMarketplaceName":arg("marketplace")?,"remotePluginId":arg("plugin")?,"skillName":arg("skill")?})
        }
        INJECT => {
            let items: Vec<Value> = serde_json::from_str(arg("items")?)?;
            if items.is_empty() {
                return Err("expected non-empty --items array".into());
            }
            json!({"threadId":parse_thread_id(m)?,"items":items})
        }
        TURN | THREAD => {
            let mut obj: serde_json::Map<String, Value> = serde_json::from_str(arg("settings")?)?;
            if obj.is_empty() {
                return Err("expected at least one setting".into());
            }
            for key in obj.keys() {
                let shared = matches!(
                    key.as_str(),
                    "approvalsReviewer"
                        | "effort"
                        | "environments"
                        | "model"
                        | "serviceTier"
                        | "summary"
                );
                let thread_only = matches!(
                    key.as_str(),
                    "approvalPolicy"
                        | "collaborationMode"
                        | "cwd"
                        | "disabledPluginIds"
                        | "multiAgentMode"
                        | "permissions"
                        | "personality"
                        | "sandboxPolicy"
                );
                if !(shared || selector == THREAD && thread_only) {
                    return Err(format!("unsupported {selector} setting: {key}").into());
                }
            }
            obj.insert("threadId".into(), json!(parse_thread_id(m)?));
            if selector == TURN {
                obj.insert("turnId".into(), json!(arg("turn")?));
            }
            Value::Object(obj)
        }
        _ => return Err("unknown context operation".into()),
    };
    Ok(Request::Call(params))
}

pub fn execute(client: &mut DaemonClient, selector: &str, request: Request) -> Result<Output> {
    let mut result = json!({"daemon":daemon_info_json(client)});
    match request {
        Request::Watch(timeout) => {
            let deadline = Instant::now() + timeout;
            loop {
                let remaining = deadline
                    .checked_duration_since(Instant::now())
                    .ok_or("timed out waiting for skills/changed")?;
                let event = client
                    .read_notification(remaining)?
                    .ok_or("timed out waiting for skills/changed")?;
                if event.method == CHANGED {
                    result["event"] = json!(CHANGED);
                    result["emitted_at_ms"] = json!(event.emitted_at_ms());
                    result["notification"] = event.to_json();
                    result["params"] = event.params.unwrap_or(Value::Null);
                    break;
                }
            }
        }
        Request::Call(params) => {
            let raw = client.request_raw(selector, Some(params))?;
            match selector {
                READ if raw.is_object()
                    && matches!(raw.get("contents"), None | Some(Value::Null | Value::String(_))) =>
                {
                    result["contents"] = raw.get("contents").cloned().unwrap_or(Value::Null);
                    result["response"] = raw;
                }
                TURN if matches!(
                    raw["status"].as_str(),
                    Some("applied" | "targetUnavailable")
                ) =>
                {
                    result["status"] = raw["status"].clone();
                    result["response"] = raw;
                }
                INJECT | THREAD if raw == json!({}) => {}
                _ => return Err(format!("unexpected {selector} response").into()),
            }
        }
    }
    Ok(Output::Json(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(selector: &str, options: &[&str]) -> Result<Request> {
        let binding = BINDINGS
            .iter()
            .find(|b| matches!(b.implementation.target,Target::Socket(s) if s==selector))
            .unwrap();
        let m = binding.contract.unwrap().parser().try_get_matches_from(
            ["cmd", "--socket", "/tmp/test.sock"]
                .into_iter()
                .chain(options.iter().copied()),
        )?;
        parse(selector, &m)
    }
    #[test]
    fn settings_cannot_redirect_a_request() {
        for settings in [
            r#"{"turnId":"another"}"#,
            r#"{"threadId":"another"}"#,
            r#"{"unsupported":false}"#,
            "{}",
            "null",
        ] {
            assert!(request(THREAD, &["--thread", "a", "--settings", settings]).is_err());
            assert!(
                request(
                    TURN,
                    &["--thread", "a", "--turn", "b", "--settings", settings]
                )
                .is_err()
            );
        }
    }
    #[test]
    fn settings_preserve_null_and_turn_scope() {
        let Request::Call(p) = request(
            TURN,
            &[
                "--thread",
                "a",
                "--turn",
                "b",
                "--settings",
                r#"{"serviceTier":null}"#,
            ],
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(p, json!({"threadId":"a","turnId":"b","serviceTier":null}));
        let only_thread = r#"{"approvalPolicy":"never"}"#;
        assert!(request(THREAD, &["--thread", "a", "--settings", only_thread]).is_ok());
        assert!(
            request(
                TURN,
                &["--thread", "a", "--turn", "b", "--settings", only_thread]
            )
            .is_err()
        );
    }
    #[test]
    fn reject_empty_mutations_and_invalid_waits() {
        for items in ["{}", "[]", "not-json"] {
            assert!(request(INJECT, &["--thread", "a", "--items", items]).is_err());
        }
        for timeout in ["0", "3601", "-1"] {
            assert!(request(CHANGED, &["--timeout", timeout]).is_err());
        }
    }
    #[test]
    fn responses_preserve_absent_null_and_extra_fields() {
        let mut client_shape = json!({
            "daemon": {
                "socket": "/tmp/test.sock",
                "version": "0.179.0",
                "user_agent": "codex/0.179.0",
                "codex_home": "/tmp/codex",
                "platform_family": "unix",
                "platform_os": "macos"
            },
            "contents": null,
            "response": { "extra": 1 }
        });
        let read_binding = BINDINGS.iter().find(|b| b.name == "protocol.plugin.skill.read").unwrap();
        assert!(matches!(read_binding.contract.unwrap().response, Response::Json(s) if s.accepts(&client_shape)));
        let skills_changed = BINDINGS.iter().find(|b| b.name == "protocol.skills.changed").unwrap();
        let changed_shape = json!({
            "daemon": client_shape["daemon"],
            "event": "skills/changed",
            "emitted_at_ms": 1_797_805_843_406i64,
            "params": {},
            "notification": { "method": "skills/changed", "params": {}, "emittedAtMs": 1_797_805_843_406i64 }
        });
        assert!(matches!(skills_changed.contract.unwrap().response, Response::Json(s) if s.accepts(&changed_shape)));
        client_shape["contents"] = json!("skill body");
        assert!(matches!(read_binding.contract.unwrap().response, Response::Json(s) if s.accepts(&client_shape)));
    }
}
