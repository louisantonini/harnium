use super::super::super::interfaces::acp::StreamControl;
use super::super::acp_turn::PromptResponse;
use super::{
    Connection, PromptRequest, SessionNewRequest, SessionResumeRequest, arg, configure,
    project_args, stdio,
};
use crate::core::{Binding, Output, Result, contract::*};
use clap::ArgMatches;
use serde_json::json;

pub(super) const BINDING: Binding = Binding::new(
    "acp.turn.steer",
    "Steer a prompt once on its first assistant thought or message. Both prompts share one connection and output stream.",
    "agy acp · session/prompt · concurrent steering",
    &stdio(run),
)
.bind(Contract {
    path: "acp turn steer",
    args: || {
        let mut args = project_args();
        args.extend([
            option("session", "ID"),
            option("text", "TEXT").required(true),
            option("steer", "TEXT").required(true),
            option("model", "FAMILY"),
            option("effort", "LEVEL"),
            option("mode", "MODE"),
        ]);
        args
    },
    effect: Effect::Submit,
    response: Response::Json(Shape::Object(&[
        ("session_id", Shape::String),
        ("stop_reason", Shape::String),
        ("steer_stop_reason", Shape::String),
        ("text", Shape::String),
    ])),
});

fn run(m: &ArgMatches) -> Result<Output> {
    let text = arg(m, "text")?;
    let steer = arg(m, "steer")?;
    let mut c = Connection::open(m)?;
    let (id, options) = if m.contains_id("session") {
        let id = arg(m, "session")?;
        c.require_session(id)?;
        let r = c
            .runtime
            .session_resume(&SessionResumeRequest::new(id, c.ws.path()))?;
        (id.to_owned(), r.config_options)
    } else {
        let r = c
            .runtime
            .session_new(&SessionNewRequest::new(c.ws.path()))?;
        (r.session_id, r.config_options)
    };
    configure(&mut c, &id, options.unwrap_or_default(), m)?;
    let mut output = String::new();
    let (first, second) = c.runtime.client_mut().steered_prompt(
        PromptRequest::text(&id, text)?.to_params_json(),
        PromptRequest::text(&id, steer)?.to_params_json(),
        |note| {
            if let Some(u) = note.as_session_update()
                && u.session_id.as_deref() == Some(&id)
                && let Some(chunk) = u.text_chunk()
            {
                if output.len() + chunk.len() > 4 * 1024 * 1024 {
                    return StreamControl::Stop;
                }
                output.push_str(chunk);
            }
            StreamControl::Continue
        },
    )?;
    for reply in [&first, &second] {
        if reply.get("sessionId").is_some_and(|sid| sid != &id) {
            return Err("unexpected ACP session".into());
        }
    }
    Ok(Output::Json(json!({
        "session_id": id,
        "text": output,
        "stop_reason": PromptResponse::from_json(&first)?.stop_reason.as_str(),
        "steer_stop_reason": PromptResponse::from_json(&second)?.stop_reason.as_str(),
    })))
}
