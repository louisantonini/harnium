use super::super::super::interfaces::acp::{ClientRequest, ClientRequestAction};
use super::super::{acp_permission_prompt as input, acp_turn::PromptResponse};
use super::*;
use serde_json::Value;

pub(super) fn args() -> Vec<Arg> {
    let mut args = project_args();
    args.extend([
        option("session", "ID"),
        option("text", "TEXT").required(true),
        option("timeout-ms", "MS").required(true),
    ]);
    args
}

fn reply(event: &Value, answer: Value) -> Result<Value> {
    for key in ["session_id", "tool_call_id", "request_id"] {
        if event[key].is_null() || event[key] != answer[key] {
            return Err(format!("wrong question {key}").into());
        }
    }
    if answer.as_object().map(|o| o.len()) != Some(4) {
        return Err("unexpected answer fields".into());
    }
    let contents = answer["content"]
        .as_object()
        .ok_or("missing answer content")?;
    let fields = event["schema"]["properties"]
        .as_object()
        .ok_or("missing form properties")?;
    if contents.is_empty() {
        return Err("empty answer".into());
    }
    for (key, value) in contents {
        let spec = fields.get(key).ok_or("unknown answer field")?;
        if spec["type"] != "string" || !value.as_str().is_some_and(|s| !s.trim().is_empty()) {
            return Err("expected nonempty string answer".into());
        }
        if let Some(items) = spec.get("oneOf")
            && !items
                .as_array()
                .is_some_and(|v| v.iter().any(|o| o["const"] == *value))
        {
            return Err("unavailable answer option".into());
        }
        if let Some(items) = spec.get("enum")
            && !items.as_array().is_some_and(|v| v.contains(value))
        {
            return Err("unavailable answer option".into());
        }
    }
    for key in fields.keys().filter(|k| !k.ends_with("_other")) {
        if contents.contains_key(key) == contents.contains_key(&format!("{key}_other")) {
            return Err("expected one response per question".into());
        }
    }
    Ok(json!({"action":"accept","content":contents}))
}

fn emit(v: Value) -> Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{v}")?;
    out.flush()?;
    Ok(())
}

fn ask(session: &str, request: ClientRequest, timeout: Duration) -> Result<Value> {
    let params = request.params.ok_or("missing question params")?;
    if request.method != "elicitation/create"
        || params["sessionId"] != session
        || params["mode"] != "form"
        || !params["toolCallId"].as_str().is_some_and(|s| !s.is_empty())
        || params["requestedSchema"]["type"] != "object"
    {
        return Err("unexpected ACP question request".into());
    }
    let properties = params["requestedSchema"]["properties"]
        .as_object()
        .ok_or("missing question fields")?;
    if properties.is_empty() || properties.values().any(|v| v["type"] != "string") {
        return Err("only string-valued question forms are supported".into());
    }
    let event = json!({"event":"question","request_id":request.id.to_json(),"session_id":session,"tool_call_id":params["toolCallId"],"message":params["message"],"schema":params["requestedSchema"]});
    if input::has_premature_buffered_input(0) {
        return Err("premature question answer".into());
    }
    emit(event.clone())?;
    let line = input::read_decision_line_with_timeout(0, timeout)?;
    reply(&event, serde_json::from_str(&line)?)
}

pub(super) fn run(m: &ArgMatches) -> Result<Output> {
    let timeout = input::parse_timeout_ms(arg(m, "timeout-ms")?)?;
    let text = arg(m, "text")?;
    let (ws, cmd) = workspace(m)?;
    let config = Config {
        client_capabilities: json!({"elicitation":{"form":{}}}),
        timeout: Duration::from_secs(15),
        ..Config::default()
    };
    let mut c = Connection {
        ws,
        runtime: AcpSessionRuntime::connect(cmd, config)?,
    };
    let id = if m.contains_id("session") {
        let id = arg(m, "session")?;
        c.require_session(id)?;
        c.runtime
            .session_resume(&SessionResumeRequest::new(id, c.ws.path()))?;
        id.to_owned()
    } else {
        c.runtime
            .session_new(&SessionNewRequest::new(c.ws.path()))?
            .session_id
    };
    let req = PromptRequest::text(&id, text)?;
    let client = c.runtime.client_mut();
    client.drain_notifications();
    client.take_dropped_notifications();
    let mut answered = false;
    let mut failure = None;
    let result = client.request_with_client_request_handler(
        "session/prompt",
        Some(req.to_params_json()),
        Duration::from_secs(120) + timeout,
        |request| {
            if answered {
                return ClientRequestAction::Refuse;
            }
            match ask(&id, request, timeout) {
                Ok(answer) => {
                    answered = true;
                    ClientRequestAction::RespondResult(answer)
                }
                Err(e) => {
                    failure = Some(e);
                    ClientRequestAction::Refuse
                }
            }
        },
    );
    if let Some(e) = failure {
        return Err(e);
    }
    let result = result?;
    if result.get("sessionId").is_some_and(|v| v != &id) {
        return Err("unexpected ACP session".into());
    }
    let response = PromptResponse::from_json(&result)?;
    if client.take_dropped_notifications() != 0 {
        return Err("incomplete ACP response".into());
    }
    let mut text = String::new();
    for update in client.drain_session_updates() {
        if update.session_id.as_deref() == Some(&id)
            && let Some(part) = update.text_chunk()
        {
            text.push_str(part);
        }
    }
    let mut completed = json!({"event":"turn_completed","session_id":id,"answered":answered,"text":text,"stop_reason":response.stop_reason.as_str()});
    if let Some(usage) = response.usage {
        completed["usage"] = usage.raw;
    }
    if let Some(meta) = response.meta {
        completed["meta"] = serde_json::Value::Object(meta);
    }
    emit(completed)?;
    Ok(Output::Streamed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn answers_are_bound_to_the_exact_form() {
        let event = json!({"request_id":"1","tool_call_id":"t","session_id":"s","schema":{"properties":{"q1":{"type":"string","oneOf":[{"const":"2"}]}}}});
        let valid =
            json!({"request_id":"1","tool_call_id":"t","session_id":"s","content":{"q1":"2"}});
        assert_eq!(reply(&event, valid.clone()).unwrap()["content"]["q1"], "2");
        for (name, value) in [
            ("request_id", json!(1)),
            ("session_id", json!("wrong")),
            ("tool_call_id", json!("x")),
            ("content", json!({"q1":"3"})),
            ("content", json!({"q2":"2"})),
            ("content", json!({})),
        ] {
            let mut bad = valid.clone();
            bad[name] = value;
            assert!(reply(&event, bad).is_err());
        }
    }
}
