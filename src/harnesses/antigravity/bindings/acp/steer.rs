use super::super::super::interfaces::acp::StreamControl;
use super::super::acp_turn::{PromptResponse, SessionUpdate};
use super::redact;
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
        ("usage", Shape::Nullable(&Shape::Any)),
        ("steer_usage", Shape::Nullable(&Shape::Any)),
        ("response_meta", Shape::Nullable(&Shape::Any)),
        ("steer_response_meta", Shape::Nullable(&Shape::Any)),
        ("settings", Shape::Object(&[])),
        (
            "session_state",
            Shape::Object(&[
                ("models", Shape::Nullable(&Shape::Any)),
                ("modes", Shape::Nullable(&Shape::Any)),
                ("config_options", Shape::Nullable(&Shape::Any)),
                ("meta", Shape::Nullable(&Shape::Any)),
            ]),
        ),
        ("usage_updates", Shape::Array(&Shape::Any)),
        ("updates", Shape::Integer),
    ])),
});

fn run(m: &ArgMatches) -> Result<Output> {
    let text = arg(m, "text")?;
    let steer = arg(m, "steer")?;
    let mut c = Connection::open(m)?;
    let (id, options, session_state) = if m.contains_id("session") {
        let id = arg(m, "session")?;
        c.require_session(id)?;
        let r = c
            .runtime
            .session_resume(&SessionResumeRequest::new(id, c.ws.path()))?;
        let state = json!({
            "models": r.raw.get("models"),
            "modes": r.raw.get("modes"),
            "config_options": r.raw.get("configOptions"),
            "meta": r.meta,
        });
        (id.to_owned(), r.config_options, state)
    } else {
        let r = c
            .runtime
            .session_new(&SessionNewRequest::new(c.ws.path()))?;
        let state = json!({
            "models": r.raw.get("models"),
            "modes": r.raw.get("modes"),
            "config_options": r.raw.get("configOptions"),
            "meta": r.meta,
        });
        (r.session_id, r.config_options, state)
    };
    let settings = configure(&mut c, &id, options.unwrap_or_default(), m)?;
    let mut output = String::new();
    let mut updates = 0usize;
    let mut usage_updates = Vec::new();
    let (first, second) = c.runtime.client_mut().steered_prompt(
        PromptRequest::text(&id, text)?.to_params_json(),
        PromptRequest::text(&id, steer)?.to_params_json(),
        |note| {
            if let Some(u) = note.as_session_update()
                && u.session_id.as_deref() == Some(&id)
            {
                updates += 1;
                if let Ok(SessionUpdate::UsageUpdate(usage)) = SessionUpdate::from_json(&u.update) {
                    usage_updates.push(redact::sanitize_json(&usage.raw).0);
                }
                if let Some(chunk) = u.text_chunk()
                    && u.update.get("thought") != Some(&serde_json::Value::Bool(true))
                    && u.update.pointer("/content/thought") != Some(&serde_json::Value::Bool(true))
                {
                    if output.len() + chunk.len() > 4 * 1024 * 1024 {
                        return StreamControl::Stop;
                    }
                    output.push_str(chunk);
                }
            }
            StreamControl::Continue
        },
    )?;
    for reply in [&first, &second] {
        if reply.get("sessionId").is_some_and(|sid| sid != &id) {
            return Err("unexpected ACP session".into());
        }
    }
    let first_resp = PromptResponse::from_json(&first)?;
    let second_resp = PromptResponse::from_json(&second)?;
    Ok(Output::Json(json!({
        "session_id": id,
        "text": output,
        "stop_reason": first_resp.stop_reason.as_str(),
        "steer_stop_reason": second_resp.stop_reason.as_str(),
        "usage": first_resp.usage.as_ref().map(|u| redact::sanitize_json(&u.raw).0),
        "steer_usage": second_resp.usage.as_ref().map(|u| redact::sanitize_json(&u.raw).0),
        "response_meta": first_resp.meta.as_ref().map(|m| redact::sanitize_json(&serde_json::Value::Object(m.clone())).0),
        "steer_response_meta": second_resp.meta.as_ref().map(|m| redact::sanitize_json(&serde_json::Value::Object(m.clone())).0),
        "settings": settings,
        "session_state": redact::sanitize_json(&session_state).0,
        "usage_updates": usage_updates,
        "updates": updates,
    })))
}
