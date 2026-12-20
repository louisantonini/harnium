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

pub const STREAM: &[Binding] = &[
    control(
        "reload_skills",
        "Write a reload_skills request to stdout. Pipe to the running client's stdin and match its control_response by ID.",
        "stream-json reload-skills",
        || vec![positional("REQUEST_ID")],
        &route(reload),
    ),
    control(
        "apply_flag_settings",
        "Write an apply_flag_settings request to stdout. Pipe to the running client's stdin and match its control_response by ID.",
        "stream-json apply-flag-settings",
        || vec![positional("REQUEST_ID"), positional("JSON")],
        &route(apply),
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
    if id.trim().is_empty() {
        return Err("expected a nonempty request ID".into());
    }
    let frame = json!({"type":"control_request","request_id":id,"request":request});
    writeln!(std::io::stdout().lock(), "{frame}")?;
    Ok(Output::Streamed)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_control_requests_before_emitting_anything() {
        for raw in ["null", "[]", "true", "1", "{", ""] {
            assert!(apply(&["key".into(), raw.into()]).is_err());
        }
        assert!(reload(&["   ".into()]).is_err());
        assert!(apply(&["".into(), "{}".into()]).is_err());
        assert!(reload(&[]).is_err());
        assert!(apply(&["key".into()]).is_err());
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
