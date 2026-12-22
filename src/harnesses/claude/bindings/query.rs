use super::session::sdk_inputs;
use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};
use serde_json::{Value, json};
use std::io::Write;

const QUERY: Binding = Binding::new(
    "session.query",
    concat!(
        "Run one SDK Query using Claude from PATH. EOF finishes input. ",
        "Send NDJSON user messages or control_request records with request_id and request.subtype listed under each control. ",
        "Wait for control_response before sending the next prompt. Initial responses in order: initial-startup, initial-settings, initial-plugins, initial-skills, initial-commands, initial-reinitialize, initial-context."
    ),
    &Target::Call(super::super::interfaces::sdk::query),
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
    ),
    QUERY.input(
        "plugins.reload",
        "reload-plugins",
        "Reload plugins for this Query. Repeat via reload_plugins on stdin with optional SDK options.",
    ),
    QUERY.input(
        "session.reinitialize",
        "reinitialize",
        "Repeat the initialization handshake. Repeat via reinitialize on stdin. May interrupt pending hooks.",
    ),
    QUERY.input(
        "context",
        "context",
        "Read context usage. Repeat via get_context_usage on stdin with detail summary or full (default, may call the token-count API).",
    ),
    QUERY.input(
        "skills.reload",
        "reload-skills",
        "Reload skills on this Query only. Repeat via reload_skills on stdin.",
    ),
    QUERY.input(
        "settings.apply",
        "apply-flag-settings",
        "Merge settings on this Query only. Repeat via apply_flag_settings on stdin.",
    ),
    QUERY.input(
        "skills.list",
        "list-skills",
        "List supported commands on this Query only. Repeat via supported_commands on stdin.",
    ),
];

const fn control(
    name: &'static str,
    usage: &'static str,
    path: &'static str,
    args: fn() -> Vec<clap::Arg>,
    route: &'static Target,
) -> Binding {
    Binding::new(
        name,
        usage,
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
        &Target::WithStreams(reload),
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
        &Target::WithStreams(apply),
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
        &Target::WithStreams(stop_task),
    ),
];


pub(crate) fn settings(raw: &str) -> Result<Value> {
    let v: Value = serde_json::from_str(raw)?;
    if !v.is_object() {
        return Err("expected a JSON settings object".into());
    }
    Ok(v)
}

fn write_request(out: &mut dyn Write, id: &str, request: Value) -> Result<Output> {
    if id.trim().is_empty() || id.chars().any(char::is_control) {
        return Err("expected a nonempty request ID".into());
    }
    let frame = json!({"type":"control_request","request_id":id,"request":request});
    writeln!(out, "{frame}")?;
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
fn reload(args: &crate::core::Inputs, streams: &mut crate::core::Streams<'_>) -> Result<Output> {
    let id = args
        .text("REQUEST_ID")
        .ok_or("expected REQUEST_ID")?;
    write_request(streams.output, id, json!({"subtype":"reload_skills"}))
}
fn apply(args: &crate::core::Inputs, streams: &mut crate::core::Streams<'_>) -> Result<Output> {
    let id = args
        .text("REQUEST_ID")
        .ok_or("expected REQUEST_ID JSON")?;
    let raw = args
        .text("JSON")
        .ok_or("expected REQUEST_ID JSON")?;
    write_request(
        streams.output,
        id,
        json!({"subtype":"apply_flag_settings","settings":settings(raw)?}),
    )
}
fn stop_task(args: &crate::core::Inputs, streams: &mut crate::core::Streams<'_>) -> Result<Output> {
    let id = args
        .text("REQUEST_ID")
        .ok_or("expected REQUEST_ID TASK_ID")?;
    let task_id = args
        .text("TASK_ID")
        .ok_or("expected REQUEST_ID TASK_ID")?;
    if !valid_task_id(task_id) {
        return Err("expected a valid task ID".into());
    }
    write_request(
        streams.output,
        id,
        json!({"subtype":"stop_task","task_id":task_id}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_native_frame_to_caller() {
        let mut bytes = Vec::new();
        let request = json!({"subtype":"reload_skills"});
        write_request(&mut bytes, "test", request.clone()).unwrap();
        assert_eq!(bytes.last(), Some(&b'\n'));
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(),
                   json!({"type":"control_request","request_id":"test","request":request}));
    }

    fn matches_for(arg_names: &[&str], values: &[&str]) -> crate::core::Inputs {
        let mut inputs = crate::core::Inputs::default();
        for (name, value) in arg_names.iter().zip(values) {
            inputs.values.insert(name.to_string(), vec![value.to_string()]);
        }
        inputs
    }

    fn call_stream(
        f: fn(&crate::core::Inputs, &mut crate::core::Streams<'_>) -> Result<Output>,
        matches: &crate::core::Inputs,
    ) -> (Result<Output>, Vec<u8>) {
        let mut out = Vec::new();
        let mut event = |_| Ok(());
        let disconnected = || Ok(false);
        let mut streams = crate::core::Streams {
            supervisor: None,
            input: None,
            output: &mut out,
            event: &mut event,
            disconnected: &disconnected,
        };
        let res = f(matches, &mut streams);
        (res, out)
    }

    #[test]
    fn rejects_invalid_control_requests_before_emitting_anything() {
        for raw in ["null", "[]", "true", "1", "{", ""] {
            let m = matches_for(&["REQUEST_ID", "JSON"], &["key", raw]);
            let (res, out) = call_stream(apply, &m);
            assert!(res.is_err());
            assert!(out.is_empty());
        }
        for (handler, names, values) in [
            (reload as fn(&crate::core::Inputs, &mut crate::core::Streams<'_>) -> Result<Output>, &["REQUEST_ID"][..], &["   "][..]),
            (reload, &["REQUEST_ID"], &["req\n"]),
            (reload, &["REQUEST_ID"], &[]),
            (apply, &["REQUEST_ID", "JSON"], &["", "{}"]),
            (apply, &["REQUEST_ID", "JSON"], &["key"]),
            (stop_task, &["REQUEST_ID", "TASK_ID"], &[]),
            (stop_task, &["REQUEST_ID", "TASK_ID"], &["req"]),
            (stop_task, &["REQUEST_ID", "TASK_ID"], &["   ", "a123"]),
            (stop_task, &["REQUEST_ID", "TASK_ID"], &["req\n", "a123"]),
        ] {
            let m = matches_for(names, values);
            let (res, out) = call_stream(handler, &m);
            assert!(res.is_err(), "expected {values:?} to be rejected");
            assert!(out.is_empty());
        }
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
            let m = matches_for(&["REQUEST_ID", "TASK_ID"], &["req", bad_task]);
            let (res, out) = call_stream(stop_task, &m);
            assert!(res.is_err(), "expected {bad_task:?} to be rejected");
            assert!(out.is_empty());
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
