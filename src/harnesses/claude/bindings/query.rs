use super::session::{sdk_impl, sdk_inputs};
use crate::core::contract::*;
use crate::core::{Binding, Implementation, Mechanism, Output, Result, Target};
use serde_json::{Value, json};
use std::io::Write;

const QUERY: Binding = Binding::new(
    "session.query",
    concat!(
        "Run one SDK Query using Claude from PATH. EOF finishes input. ",
        "Send NDJSON user messages or control_request records with request_id and request.subtype listed under each control. ",
        "Wait for control_response before sending the next prompt. Initial responses in order: initial-startup, initial-settings, initial-plugins, initial-skills, initial-commands, initial-reinitialize, initial-context."
    ),
    "@anthropic-ai/claude-agent-sdk · query",
    &sdk_impl(super::super::interfaces::sdk::query),
).bind(Contract {
    path: "sdk query",
    args: || {
        let mut args = sdk_inputs();
        args.extend([
            flag("startup").help("Pre-warm this Query and acknowledge readiness before consuming stdin"),
            flag("reload-plugins").help("Reload plugin contributions before consuming stdin"),
            flag("reinitialize").help("Repeat initialization before consuming stdin"),
            option("context", "DETAIL").value_parser(["summary", "full"]).help("Inspect context before consuming stdin (summary estimates or full token counts)"),
            flag("project-settings").help("Load project settings and skills for this Query"),
            option("apply-flag-settings", "JSON").help("Apply a settings object before consuming stdin"),
            flag("reload-skills").help("Reload skills after initial settings and before consuming stdin"),
            flag("list-skills").help("List supported commands before consuming stdin"),
        ]);
        args
    },
    effect: Effect::Launch,
    response: Response::Native("NDJSON SDK messages and control_response records"),
});

pub const SDK: &[Binding] = &[
    QUERY,
    QUERY.input(
        "session.startup",
        "startup",
        "Warm the subprocess with this Query's project options before accepting input.",
        "@anthropic-ai/claude-agent-sdk · startup",
    ),
    QUERY.input(
        "plugins.reload",
        "reload-plugins",
        "Reload plugins for this Query. Repeat via reload_plugins on stdin with optional SDK options.",
        "@anthropic-ai/claude-agent-sdk · Query.reloadPlugins",
    ),
    QUERY.input(
        "session.reinitialize",
        "reinitialize",
        "Repeat the initialization handshake. Repeat via reinitialize on stdin. May interrupt pending hooks.",
        "@anthropic-ai/claude-agent-sdk · Query.reinitialize",
    ),
    QUERY.input(
        "context",
        "context",
        "Read context usage. Repeat via get_context_usage on stdin with detail summary or full (default, may call the token-count API).",
        "@anthropic-ai/claude-agent-sdk · Query.getContextUsage",
    ),
    QUERY.input(
        "skills.reload",
        "reload-skills",
        "Reload skills on this Query only. Repeat via reload_skills on stdin.",
        "@anthropic-ai/claude-agent-sdk · Query.reloadSkills",
    ),
    QUERY.input(
        "settings.apply",
        "apply-flag-settings",
        "Merge settings on this Query only. Repeat via apply_flag_settings on stdin.",
        "@anthropic-ai/claude-agent-sdk · Query.applyFlagSettings",
    ),
    QUERY.input(
        "skills.list",
        "list-skills",
        "List supported commands on this Query only. Repeat via supported_commands on stdin.",
        "@anthropic-ai/claude-agent-sdk · Query.supportedCommands",
    ),
];

const fn control(
    name: &'static str,
    usage: &'static str,
    path: &'static str,
    args: fn() -> Vec<clap::Arg>,
    route: &'static Implementation,
) -> Binding {
    Binding::new(
        name,
        usage,
        "claude -p --input-format stream-json · control_request",
        route,
    )
    .bind(Contract {
        path,
        args,
        effect: Effect::Encode,
        response: Response::Stream(Shape::Object(&[
            ("type", Shape::String),
            ("request_id", Shape::String),
            ("request", Shape::Any),
        ])),
    })
}

fn request_id_arg() -> clap::Arg {
    positional("REQUEST_ID")
        .help("Non-empty caller request ID to correlate the control_response on stdout")
}

pub const STREAM: &[Binding] = &[
    control(
        "reload_skills",
        "Write a reload_skills request to stdout. Pipe to the running client's stdin and match its control_response by ID.",
        "stream-json reload-skills",
        || vec![request_id_arg()],
        &route(reload),
    ),
    control(
        "apply_flag_settings",
        "Write an apply_flag_settings request to stdout. Pipe to the running client's stdin and match its control_response by ID.",
        "stream-json apply-flag-settings",
        || {
            vec![
                request_id_arg(),
                positional("JSON").help("JSON settings object string to merge via apply_flag_settings"),
            ]
        },
        &route(apply),
    ),
    control(
        "stop_task",
        "Write a stop_task request to stdout. Pipe to the caller's owned stream-json client stdin for a live task on that connection and verify task_updated/task_notification plus control_response by ID.",
        "stream-json stop-task",
        || {
            vec![
                request_id_arg(),
                positional("TASK_ID").help(
                    "Live task ID on the stream-json connection (up to 128 chars: ASCII alphanumeric, _, -, :, .)",
                ),
            ]
        },
        &route(stop_task),
    ),
];

const fn route(handle: fn(&[String]) -> Result<Output>) -> Implementation {
    Implementation {
        id: "stream-json",
        mechanism: Mechanism::Stdio,
        custom: false,
        target: Target::Global(handle),
    }
}

pub(crate) fn settings(raw: &str) -> Result<Value> {
    let v: Value = serde_json::from_str(raw)?;
    if !v.is_object() {
        return Err("expected a JSON settings object".into());
    }
    Ok(v)
}

fn emit(id: &str, request: Value) -> Result<Output> {
    if id.trim().is_empty() || id.chars().any(char::is_control) {
        return Err("expected a nonempty request ID".into());
    }
    let frame = json!({"type":"control_request","request_id":id,"request":request});
    writeln!(std::io::stdout().lock(), "{frame}")?;
    Ok(Output::Streamed)
}
pub(crate) fn valid_task_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && !id.contains("..")
        && id.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.'))
}
fn reload(args: &[String]) -> Result<Output> {
    let [id] = args else {
        return Err("expected REQUEST_ID".into());
    };
    emit(id, json!({"subtype":"reload_skills"}))
}
fn apply(args: &[String]) -> Result<Output> {
    let [id, raw] = args else {
        return Err("expected REQUEST_ID JSON".into());
    };
    emit(
        id,
        json!({"subtype":"apply_flag_settings","settings":settings(raw)?}),
    )
}
fn stop_task(args: &[String]) -> Result<Output> {
    let [id, task_id] = args else {
        return Err("expected REQUEST_ID TASK_ID".into());
    };
    if !valid_task_id(task_id) {
        return Err("expected a valid task ID".into());
    }
    emit(id, json!({"subtype":"stop_task","task_id":task_id}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_control_requests_before_emitting_anything() {
        for raw in ["null", "[]", "true", "1", "{", ""] {
            assert!(apply(&["key".into(), raw.into()]).is_err());
        }
        assert!(reload(&["   ".into()]).is_err());
        assert!(reload(&["req\n".into()]).is_err());
        assert!(apply(&["".into(), "{}".into()]).is_err());
        assert!(reload(&[]).is_err());
        assert!(apply(&["key".into()]).is_err());
        assert!(stop_task(&[]).is_err());
        assert!(stop_task(&["req".into()]).is_err());
        assert!(stop_task(&["   ".into(), "a123".into()]).is_err());
        assert!(stop_task(&["req\n".into(), "a123".into()]).is_err());
        for bad_task in [
            "",
            "   ",
            "-flag",
            "../escape",
            "..",
            "a/b",
            "a\\b",
            "has space",
            "a\nb",
        ] {
            assert!(
                stop_task(&["req".into(), bad_task.into()]).is_err(),
                "expected {bad_task:?} to be rejected"
            );
        }
        assert!(valid_task_id("abdbb821bae7835b6"));
        assert!(valid_task_id("task_1:sub-0.ok"));
    }

    #[test]
    fn context_detail_must_be_explicit_and_supported() {
        let parser = QUERY.contract.unwrap().parser();
        for detail in ["full", "summary", "unknown", ""] {
            let args = [
                "query",
                "--sdk",
                "/sdk",
                "--project",
                "/project",
                "--context",
                detail,
            ];
            assert_eq!(
                parser.clone().try_get_matches_from(args).is_ok(),
                matches!(detail, "full" | "summary")
            );
        }
    }

    #[test]
    fn preserves_settings_for_native_validation() {
        let v = json!({"hooks":{"UserPromptSubmit":[]},"outputStyle":"Concise"});
        assert_eq!(settings(&v.to_string()).unwrap(), v);
    }
}
