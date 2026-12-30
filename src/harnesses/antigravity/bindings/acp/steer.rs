use super::super::super::interfaces::acp::{SteerPhase, StreamControl};
use super::super::acp_turn::{PromptResponse, SessionUpdate};
use super::redact;
use super::{
    Connection, LiveTurnUpdateCollector, PromptRequest, SessionNewRequest, SessionResumeRequest,
    arg, configure, optional_session_arg, project_args, prompt_text_arg, turn_option_args,
};
use crate::core::{Binding, Output, Target, Result, contract::*};
use crate::core::Inputs;
use serde_json::json;

const MAX_STEER_TEXT_BYTES: usize = 4 * 1024 * 1024;
const MAX_STEER_UPDATES: usize = 65_536;

pub(super) const BINDING: Binding = Binding::new(
    "turn.steer",
    "Steer a prompt once on its first assistant thought or message. Both prompts share one connection and output stream.",
    &Target::Call(run),
)
.bind(Contract {
    path: "acp turn steer",
    args: || {
        let mut args = project_args();
        args.extend([
            optional_session_arg(),
            prompt_text_arg(),
            option("steer", "TEXT")
                .required(true)
                .help("Non-empty steering prompt submitted concurrently on the first assistant thought or message update"),
        ]);
        args.extend(turn_option_args());
        args
    },
    effect: Effect::Submit,
    response: Response::Json(Shape::Object(&[
        ("session_id", Shape::String),
        ("stop_reason", Shape::String),
        ("steer_stop_reason", Shape::String),
        ("text", Shape::String),
        ("pre_steer_text", Shape::String),
        ("post_steer_text", Shape::String),
        ("concurrent_text", Shape::String),
        ("post_initial_reply_text", Shape::String),
        (
            "steer_boundary",
            Shape::Object(&[
                ("trigger_update_index", Shape::Nullable(&Shape::Integer)),
                ("post_steer_start_index", Shape::Nullable(&Shape::Integer)),
                (
                    "post_initial_reply_start_index",
                    Shape::Nullable(&Shape::Integer),
                ),
            ]),
        ),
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
        ("turn_updates", Shape::Array(&Shape::Any)),
        ("tool_calls", Shape::Array(&Shape::Any)),
        ("omitted", Shape::Object(&[])),
        ("truncated", Shape::Boolean),
        ("truncation_reason", Shape::Nullable(&Shape::String)),
    ])),
});

fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn push_bounded_text(
    output: &mut String,
    phase_buf: &mut String,
    post_steer_buf: Option<&mut String>,
    chunk: &str,
) -> bool {
    let remaining = MAX_STEER_TEXT_BYTES.saturating_sub(output.len());
    let slice = truncate_utf8(chunk, remaining);
    output.push_str(slice);
    phase_buf.push_str(slice);
    if let Some(post) = post_steer_buf {
        post.push_str(slice);
    }
    slice.len() < chunk.len()
}

fn run(m: &Inputs) -> Result<Output> {
    let text = arg(m, "text")?;
    let steer = arg(m, "steer")?;
    let mut c = Connection::open(m)?;
    let (id, options, session_state) = if m.contains("session") {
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
    let mut pre_steer_text = String::new();
    let mut post_steer_text = String::new();
    let mut concurrent_text = String::new();
    let mut post_initial_reply_text = String::new();
    let mut updates = 0usize;
    let mut usage_updates = Vec::new();
    let mut collector = LiveTurnUpdateCollector::new(Some(MAX_STEER_UPDATES));
    let mut trigger_update_index: Option<usize> = None;
    let mut post_steer_start_index: Option<usize> = None;
    let mut post_initial_reply_start_index: Option<usize> = None;
    let mut truncation_reason: Option<&'static str> = None;
    let mut text_truncated = false;
    let mut parse_error: Option<String> = None;

    let outcome = c.runtime.client_mut().steered_prompt_with_phase(
        PromptRequest::text(&id, text)?.to_params_json(),
        PromptRequest::text(&id, steer)?.to_params_json(),
        |note, phase| {
            if let Some(u) = note.as_session_update()
                && u.session_id.as_deref() == Some(&id)
            {
                let seq = updates;
                updates += 1;
                if phase == SteerPhase::PreSteer
                    && matches!(
                        u.kind.as_deref(),
                        Some("agent_message_chunk" | "agent_thought_chunk")
                    )
                    && trigger_update_index.is_none()
                {
                    trigger_update_index = Some(seq);
                }
                if phase != SteerPhase::PreSteer && post_steer_start_index.is_none() {
                    post_steer_start_index = Some(seq);
                }
                if phase == SteerPhase::PostInitialReply && post_initial_reply_start_index.is_none()
                {
                    post_initial_reply_start_index = Some(seq);
                }
                match SessionUpdate::from_json(&u.update) {
                    Ok(parsed) => {
                        if let SessionUpdate::UsageUpdate(usage) = &parsed {
                            usage_updates.push(redact::sanitize_json(&usage.raw).0);
                        }
                        // Once a character no longer fits, later chunks cannot extend the prefix.
                        if !text_truncated
                            && let SessionUpdate::AgentMessageChunk(block) = &parsed
                            && let Some(chunk) = block.as_text()
                        {
                            text_truncated = match phase {
                                SteerPhase::PreSteer => {
                                    push_bounded_text(&mut output, &mut pre_steer_text, None, chunk)
                                }
                                SteerPhase::Concurrent => push_bounded_text(
                                    &mut output,
                                    &mut concurrent_text,
                                    Some(&mut post_steer_text),
                                    chunk,
                                ),
                                SteerPhase::PostInitialReply => push_bounded_text(
                                    &mut output,
                                    &mut post_initial_reply_text,
                                    Some(&mut post_steer_text),
                                    chunk,
                                ),
                                SteerPhase::PostSteerReply => push_bounded_text(
                                    &mut output,
                                    &mut post_steer_text,
                                    None,
                                    chunk,
                                ),
                            };
                            if text_truncated && truncation_reason.is_none() {
                                truncation_reason = Some("max_text_bytes");
                            }
                        }
                        collector.push(seq, &parsed, Some(phase.as_str()));
                        if collector.updates_truncated && truncation_reason.is_none() {
                            truncation_reason = Some("max_updates");
                        }
                    }
                    Err(err) => {
                        if parse_error.is_none() {
                            parse_error = Some(err.to_string());
                        }
                        return StreamControl::Stop;
                    }
                }
            }
            StreamControl::Continue
        },
    );
    if let Some(err) = parse_error {
        return Err(err.into());
    }
    let (first, second) = outcome?;
    for reply in [&first, &second] {
        if reply.get("sessionId").is_some_and(|sid| sid != &id) {
            return Err("unexpected ACP session".into());
        }
    }
    let first_resp = PromptResponse::from_json(&first)?;
    let second_resp = PromptResponse::from_json(&second)?;
    let truncated = truncation_reason.is_some();
    Ok(Output::Json(json!({
        "session_id": id,
        "text": output,
        "pre_steer_text": pre_steer_text,
        "post_steer_text": post_steer_text,
        "concurrent_text": concurrent_text,
        "post_initial_reply_text": post_initial_reply_text,
        "steer_boundary": {
            "trigger_update_index": trigger_update_index,
            "post_steer_start_index": post_steer_start_index,
            "post_initial_reply_start_index": post_initial_reply_start_index,
        },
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
        "turn_updates": collector.turn_updates,
        "tool_calls": collector.tool_calls,
        "omitted": collector.omitted_json(),
        "truncated": truncated,
        "truncation_reason": truncation_reason,
    })))
}
