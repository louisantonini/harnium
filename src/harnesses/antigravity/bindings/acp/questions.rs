use super::super::super::interfaces::acp::{
    ClientRequest, ClientRequestAction, JSONRPC_VERSION, RequestId as RpcRequestId,
};
use super::super::{
    acp_permission_prompt as input,
    acp_turn::{
        RequestId as TurnRequestId, TerminalFailure, TurnAggregator, TurnOutcome,
    },
};
use super::*;
use serde_json::{Map, Value, json};
use std::{collections::HashSet, os::fd::AsRawFd};

const MAX_ELICITATIONS_PER_TURN: usize = 64;

pub(super) fn args() -> Vec<Arg> {
    let mut args = project_args();
    args.extend([
        optional_session_arg(),
        prompt_text_arg(),
        option("timeout-ms", "MS")
            .required(true)
            .help("Positive integer milliseconds (1 to 600000) to wait on stdin for one bound JSON elicitation reply after emitting `question`"),
    ]);
    args.extend(turn_option_args());
    args
}

fn validate_choice_list(choices: &[Value], value: &Value) -> bool {
    choices.iter().any(|entry| {
        if let Some(obj) = entry.as_object() {
            obj.get("const") == Some(value)
        } else {
            entry == value
        }
    })
}

fn validate_schema_property(spec: &Value) -> Result<()> {
    let obj = spec
        .as_object()
        .ok_or("question property schema must be an object")?;
    match obj.get("type").and_then(Value::as_str) {
        Some("string" | "boolean" | "integer" | "number") => Ok(()),
        Some("array") => {
            if let Some(items) = obj.get("items") {
                let items_obj = items
                    .as_object()
                    .ok_or("array question `items` must be an object")?;
                if let Some(item_type) = items_obj.get("type").and_then(Value::as_str)
                    && !matches!(item_type, "string" | "boolean" | "integer" | "number")
                {
                    return Err("unsupported array item type in question schema".into());
                }
            }
            Ok(())
        }
        None if obj.contains_key("enum") || obj.contains_key("oneOf") => Ok(()),
        _ => Err("unsupported question field schema".into()),
    }
}

fn validate_field_value(spec: &Value, value: &Value) -> Result<()> {
    let obj = spec
        .as_object()
        .ok_or("question field schema must be an object")?;
    match obj.get("type").and_then(Value::as_str) {
        Some("string") => validate_string_value(obj, value),
        Some("array") => validate_array_value(obj, value),
        Some("boolean") => {
            if !value.is_boolean() {
                return Err("expected boolean answer".into());
            }
            Ok(())
        }
        Some("integer") => {
            let num = value
                .as_i64()
                .map(|v| v as f64)
                .or_else(|| value.as_u64().map(|v| v as f64))
                .ok_or("expected integer answer")?;
            validate_numeric_bounds(obj, num)
        }
        Some("number") => {
            let num = value
                .as_f64()
                .filter(|v| v.is_finite())
                .ok_or("expected finite number answer")?;
            validate_numeric_bounds(obj, num)
        }
        None => {
            if let Some(items) = obj.get("oneOf").and_then(Value::as_array)
                && !validate_choice_list(items, value)
            {
                return Err("unavailable answer option".into());
            }
            if let Some(items) = obj.get("enum").and_then(Value::as_array)
                && !items.contains(value)
            {
                return Err("unavailable answer option".into());
            }
            Ok(())
        }
        _ => Err("unsupported question field schema".into()),
    }
}

fn validate_string_value(obj: &Map<String, Value>, value: &Value) -> Result<()> {
    let s = value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("expected nonempty string answer")?;
    let char_len = s.chars().count();
    if let Some(min_len) = obj.get("minLength").and_then(Value::as_u64)
        && (char_len as u64) < min_len
    {
        return Err("string answer shorter than minLength".into());
    }
    if let Some(max_len) = obj.get("maxLength").and_then(Value::as_u64)
        && (char_len as u64) > max_len
    {
        return Err("string answer longer than maxLength".into());
    }
    if let Some(items) = obj.get("oneOf").and_then(Value::as_array)
        && !validate_choice_list(items, value)
    {
        return Err("unavailable answer option".into());
    }
    if let Some(items) = obj.get("enum").and_then(Value::as_array)
        && !items.contains(value)
    {
        return Err("unavailable answer option".into());
    }
    Ok(())
}

fn validate_array_value(obj: &Map<String, Value>, value: &Value) -> Result<()> {
    let arr = value.as_array().ok_or("expected array answer")?;
    if let Some(min_items) = obj.get("minItems").and_then(Value::as_u64)
        && (arr.len() as u64) < min_items
    {
        return Err("array answer has fewer items than minItems".into());
    }
    if let Some(max_items) = obj.get("maxItems").and_then(Value::as_u64)
        && (arr.len() as u64) > max_items
    {
        return Err("array answer exceeds maxItems".into());
    }
    if obj.get("uniqueItems").and_then(Value::as_bool) == Some(true) {
        for (i, left) in arr.iter().enumerate() {
            if arr[i + 1..].iter().any(|right| right == left) {
                return Err("array answer contains duplicate items".into());
            }
        }
    }
    if let Some(items_schema) = obj.get("items") {
        let items_obj = items_schema
            .as_object()
            .ok_or("array `items` schema must be an object")?;
        for elem in arr {
            if let Some(choices) = items_obj
                .get("anyOf")
                .or_else(|| items_obj.get("oneOf"))
                .and_then(Value::as_array)
            {
                if !validate_choice_list(choices, elem) {
                    return Err("unavailable array answer option".into());
                }
            } else if let Some(choices) = items_obj.get("enum").and_then(Value::as_array) {
                if !choices.contains(elem) {
                    return Err("unavailable array answer option".into());
                }
            } else {
                validate_field_value(items_schema, elem)?;
            }
        }
    }
    Ok(())
}

fn validate_numeric_bounds(obj: &Map<String, Value>, num: f64) -> Result<()> {
    if let Some(min) = obj.get("minimum").and_then(Value::as_f64)
        && num < min
    {
        return Err("numeric answer below minimum".into());
    }
    if let Some(max) = obj.get("maximum").and_then(Value::as_f64)
        && num > max
    {
        return Err("numeric answer above maximum".into());
    }
    Ok(())
}

fn reply(event: &Value, answer: Value) -> Result<Value> {
    let ans_obj = answer.as_object().ok_or("answer must be a JSON object")?;
    for key in ans_obj.keys() {
        if !matches!(
            key.as_str(),
            "session_id"
                | "tool_call_id"
                | "request_id"
                | "elicitation_id"
                | "action"
                | "content"
                | "_meta"
        ) {
            return Err("unexpected answer fields".into());
        }
    }
    for key in ["session_id", "request_id"] {
        if event[key].is_null() || event[key] != answer[key] {
            return Err(format!("wrong question {key}").into());
        }
    }
    if event["tool_call_id"].is_null() {
        if answer.get("tool_call_id").is_some_and(|v| !v.is_null()) {
            return Err("wrong question tool_call_id".into());
        }
    } else if event["tool_call_id"] != answer["tool_call_id"] {
        return Err("wrong question tool_call_id".into());
    }
    if let Some(eid) = answer.get("elicitation_id").filter(|v| !v.is_null())
        && (event["elicitation_id"].is_null() || &event["elicitation_id"] != eid)
    {
        return Err("wrong question elicitation_id".into());
    }

    let action = match ans_obj.get("action") {
        None => "accept",
        Some(v) => match v.as_str() {
            Some("accept" | "decline" | "cancel") => v.as_str().unwrap(),
            _ => return Err("unsupported elicitation action".into()),
        },
    };
    let meta = match ans_obj.get("_meta") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_object()
                .ok_or("answer `_meta` must be a JSON object")?
                .clone(),
        ),
    };

    let mode = event["mode"].as_str().unwrap_or("form");
    if action != "accept" || mode == "url" {
        if ans_obj.get("content").is_some_and(|v| !v.is_null()) {
            return Err("unexpected content for non-form or non-accept action".into());
        }
        let mut out = Map::new();
        out.insert("action".into(), Value::String(action.to_owned()));
        if let Some(m) = meta {
            out.insert("_meta".into(), Value::Object(m));
        }
        return Ok(Value::Object(out));
    }

    let contents = ans_obj
        .get("content")
        .and_then(Value::as_object)
        .ok_or("missing answer content")?;
    let fields = event["schema"]["properties"]
        .as_object()
        .ok_or("missing form properties")?;

    for (key, value) in contents {
        let spec = fields.get(key).ok_or("unknown answer field")?;
        validate_field_value(spec, value)?;
    }

    let required_list = event["schema"]
        .get("required")
        .and_then(Value::as_array);
    if let Some(req_keys) = required_list {
        for req in req_keys {
            let Some(k) = req.as_str() else {
                return Err("schema `required` entries must be strings".into());
            };
            if !contents.contains_key(k) {
                return Err(format!("missing required answer field `{k}`").into());
            }
        }
    }

    for key in fields.keys().filter(|k| !k.ends_with("_other")) {
        let other_key = format!("{key}_other");
        if fields.contains_key(&other_key) {
            let has_primary = contents.contains_key(key);
            let has_other = contents.contains_key(&other_key);
            if !has_primary && !has_other {
                return Err("expected one response per question".into());
            }
            if fields[key].get("type").and_then(Value::as_str) == Some("array") {
                if has_primary
                    && !has_other
                    && contents[key]
                        .as_array()
                        .is_none_or(|items| items.is_empty())
                {
                    return Err("expected non-empty array selection or _other response".into());
                }
            } else if has_primary && has_other {
                return Err("expected one response per question".into());
            }
        }
    }

    let explicit_empty_required = required_list.is_some_and(Vec::is_empty);
    if !fields.is_empty() && contents.is_empty() && !explicit_empty_required {
        return Err("empty answer".into());
    }

    let mut out = Map::new();
    out.insert("action".into(), Value::String("accept".into()));
    out.insert("content".into(), Value::Object(contents.clone()));
    if let Some(m) = meta {
        out.insert("_meta".into(), Value::Object(m));
    }
    Ok(Value::Object(out))
}

fn emit(streams: &mut crate::core::Streams<'_>, v: Value) -> Result<()> {
    if !STREAM_SHAPE.accepts(&v) {
        return Err("internal question stream event violated declared output shape".into());
    }
    writeln!(streams.output, "{v}")?;
    streams.output.flush()?;
    Ok(())
}

fn parse_question_event(session: &str, request: &ClientRequest) -> Result<Value> {
    let params = request
        .params
        .as_ref()
        .and_then(Value::as_object)
        .ok_or("missing question params")?;
    if request.method != "elicitation/create"
        || params.get("sessionId").and_then(Value::as_str) != Some(session)
    {
        return Err("unexpected ACP question request".into());
    }

    let mode = match params.get("mode").and_then(Value::as_str) {
        Some("form") => "form",
        Some("url") => "url",
        None if params.contains_key("requestedSchema") => "form",
        None if params.contains_key("url") => "url",
        _ => return Err("unexpected ACP question request".into()),
    };

    let tool_call_id = match params.get("toolCallId") {
        None | Some(Value::Null) => Value::Null,
        Some(v) => {
            let s = v
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or("invalid ACP question toolCallId")?;
            Value::String(s.to_owned())
        }
    };
    let elicitation_id = match params.get("elicitationId") {
        None | Some(Value::Null) => Value::Null,
        Some(v) => {
            let s = v
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or("invalid ACP question elicitationId")?;
            Value::String(s.to_owned())
        }
    };
    if tool_call_id.is_null() && elicitation_id.is_null() {
        return Err("unexpected ACP question request".into());
    }
    let message = match params.get("message") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(s)) => Value::String(s.clone()),
        Some(_) => return Err("invalid ACP question message".into()),
    };
    let meta = match params.get("_meta") {
        None | Some(Value::Null) => Value::Null,
        Some(v) if v.is_object() => v.clone(),
        Some(_) => return Err("invalid ACP question `_meta`".into()),
    };

    let (schema, url) = if mode == "form" {
        let schema_val = params
            .get("requestedSchema")
            .ok_or("missing question requestedSchema")?;
        let schema_obj = schema_val
            .as_object()
            .ok_or("question requestedSchema must be an object")?;
        if schema_obj.get("type").and_then(Value::as_str) != Some("object") {
            return Err("unexpected ACP question request".into());
        }
        let properties = schema_obj
            .get("properties")
            .and_then(Value::as_object)
            .ok_or("missing question fields")?;
        for spec in properties.values() {
            validate_schema_property(spec)?;
        }
        if let Some(req) = schema_obj.get("required") {
            let req_arr = req
                .as_array()
                .ok_or("question schema `required` must be an array")?;
            for item in req_arr {
                let key = item
                    .as_str()
                    .ok_or("question schema `required` entries must be strings")?;
                if !properties.contains_key(key) {
                    return Err("question schema `required` references unknown field".into());
                }
            }
        }
        (schema_val.clone(), Value::Null)
    } else {
        let url_str = params
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
            .ok_or("url elicitation missing valid `url`")?;
        (Value::Null, Value::String(url_str.to_owned()))
    };

    Ok(json!({
        "event": "question",
        "request_id": request.id.to_json(),
        "session_id": session,
        "tool_call_id": tool_call_id,
        "mode": mode,
        "message": message,
        "schema": schema,
        "url": url,
        "elicitation_id": elicitation_id,
        "meta": meta,
    }))
}

fn ask(
    session: &str,
    request: ClientRequest,
    timeout: Duration,
    streams: &mut crate::core::Streams<'_>,
) -> Result<(Value, Value)> {
    let event = parse_question_event(session, &request)?;
    let input_fd = streams.input.ok_or("missing input")?.as_raw_fd();
    if input::has_premature_buffered_input(input_fd) {
        return Err("premature question answer".into());
    }
    emit(streams, event.clone())?;
    let line = input::read_decision_line_with_timeout(input_fd, timeout)?;
    let answer_payload = reply(&event, serde_json::from_str(&line)?)?;
    let record = json!({
        "request_id": event["request_id"],
        "tool_call_id": event["tool_call_id"],
        "mode": event["mode"],
        "elicitation_id": event["elicitation_id"],
        "url": event["url"],
        "action": answer_payload["action"],
        "content": answer_payload.get("content").cloned().unwrap_or(Value::Null),
        "meta": answer_payload.get("_meta").cloned().unwrap_or(Value::Null),
    });
    Ok((answer_payload, record))
}

fn notification_frame(notification: &super::super::super::interfaces::acp::Notification) -> Value {
    let mut map = Map::new();
    map.insert("jsonrpc".into(), Value::String(JSONRPC_VERSION.into()));
    map.insert("method".into(), Value::String(notification.method.clone()));
    if let Some(params) = &notification.params {
        map.insert("params".into(), params.clone());
    }
    Value::Object(map)
}

pub(super) fn run(m: &Inputs, streams: &mut crate::core::Streams<'_>) -> Result<Output> {
    let timeout = input::parse_timeout_ms(arg(m, "timeout-ms")?)?;
    let text = arg(m, "text")?;
    let (ws, cmd) = workspace(m)?;
    let config = Config {
        client_capabilities: json!({"elicitation":{"form":{}}}),
        timeout: Duration::from_secs(15),
        max_notifications: input::PROMPT_MAX_NOTIFICATIONS,
        ..Config::default()
    };
    let mut c = Connection {
        ws,
        runtime: AcpSessionRuntime::connect(cmd, config)?,
    };
    let (id, config_options) = if m.contains("session") {
        let id = arg(m, "session")?;
        c.require_session(id)?;
        let resumed = c
            .runtime
            .session_resume(&SessionResumeRequest::new(id, c.ws.path()))?;
        (id.to_owned(), resumed.config_options)
    } else {
        let created = c
            .runtime
            .session_new(&SessionNewRequest::new(c.ws.path()))?;
        (created.session_id, created.config_options)
    };
    let settings = super::configure(&mut c, &id, config_options.unwrap_or_default(), m)?;
    let req = PromptRequest::text(&id, text)?;
    let client = c.runtime.client_mut();
    client.drain_notifications();
    client.take_dropped_notifications();
    let mut seen_request_ids: HashSet<RpcRequestId> = HashSet::new();
    let mut elicitations: Vec<Value> = Vec::new();
    let mut failure = None;
    let result = client.request_with_client_request_handler(
        "session/prompt",
        Some(req.to_params_json()),
        Duration::from_secs(120) + timeout,
        |request| {
            if elicitations.len() >= MAX_ELICITATIONS_PER_TURN {
                failure = Some(
                    format!("elicitation request count exceeded limit of {MAX_ELICITATIONS_PER_TURN}")
                        .into(),
                );
                return ClientRequestAction::Refuse;
            }
            if !seen_request_ids.insert(request.id.clone()) {
                failure = Some(format!("duplicate ACP question request id {}", request.id).into());
                return ClientRequestAction::Refuse;
            }
            match ask(&id, request, timeout, streams) {
                Ok((answer, mut record)) => {
                    if let Some(obj) = record.as_object_mut() {
                        obj.insert("index".into(), json!(elicitations.len()));
                    }
                    elicitations.push(record);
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
    if client.take_dropped_notifications() != 0 {
        return Err("incomplete ACP response".into());
    }
    if result.get("sessionId").is_some_and(|v| v != &id) {
        return Err("unexpected ACP session".into());
    }

    let prompt_id = TurnRequestId::Integer(1);
    let mut aggregator = TurnAggregator::for_prompt(id.clone(), prompt_id.clone())?;
    for notification in &client.drain_notifications() {
        aggregator.ingest_frame(&notification_frame(notification))?;
    }
    aggregator.ingest_frame(&json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": prompt_id.to_json(),
        "result": result,
    }))?;
    let turn = aggregator.into_summary();
    if let Some(TurnOutcome::Failed(err)) = &turn.outcome {
        let msg = match err {
            TerminalFailure::ProtocolViolation(reason) => reason.clone(),
            TerminalFailure::RpcError(err) => err.to_string(),
            TerminalFailure::UnexpectedEof { request_id } => {
                format!("unexpected EOF waiting for session/prompt response (id {request_id})")
            }
        };
        return Err(msg.into());
    }

    let mut completed = input::format_turn_summary_fields(&id, &turn, Some(&settings))?;
    completed.insert("answered".into(), Value::Bool(!elicitations.is_empty()));
    completed.insert("answered_count".into(), json!(elicitations.len()));
    completed.insert("elicitations".into(), Value::Array(elicitations));
    emit(streams, Value::Object(completed))?;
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

    #[test]
    fn supports_multiselect_other_primitives_decline_cancel_and_url_mode() {
        let req = ClientRequest {
            id: RpcRequestId::String("q-1".into()),
            method: "elicitation/create".into(),
            params: Some(json!({
                "sessionId": "sess-1",
                "toolCallId": "tc-1",
                "elicitationId": "el-1",
                "mode": "form",
                "message": "The agent has 2 questions.",
                "_meta": {"source": "ask_question"},
                "requestedSchema": {
                    "type": "object",
                    "properties": {
                        "q1": {"type": "string", "oneOf": [{"const": "1", "title": "Blue"}, {"const": "2", "title": "Yellow"}]},
                        "q1_other": {"type": "string"},
                        "q2": {"type": "array", "items": {"anyOf": [{"const": "1", "title": "Alpha"}, {"const": "2", "title": "Beta"}]}, "uniqueItems": true},
                        "q2_other": {"type": "string"},
                        "ok": {"type": "boolean"},
                        "count": {"type": "integer", "minimum": 1, "maximum": 10},
                        "ratio": {"type": "number", "minimum": 0.0, "maximum": 1.0}
                    },
                    "required": ["ok"]
                }
            })),
        };
        let event = parse_question_event("sess-1", &req).unwrap();
        assert_eq!(event["mode"], "form");
        assert_eq!(event["elicitation_id"], "el-1");
        assert_eq!(event["meta"]["source"], "ask_question");

        // Multi-select + _other combined, plus boolean/integer/number.
        let valid_multi = json!({
            "request_id": "q-1",
            "session_id": "sess-1",
            "tool_call_id": "tc-1",
            "elicitation_id": "el-1",
            "action": "accept",
            "content": {
                "q1": "2",
                "q2": ["1", "2"],
                "q2_other": "Gamma",
                "ok": true,
                "count": 3,
                "ratio": 0.5
            }
        });
        let out = reply(&event, valid_multi).unwrap();
        assert_eq!(out["action"], "accept");
        assert_eq!(out["content"]["q2"], json!(["1", "2"]));
        assert_eq!(out["content"]["q2_other"], "Gamma");
        assert_eq!(out["content"]["count"], 3);

        // Single-select cannot set both q1 and q1_other.
        assert!(
            reply(
                &event,
                json!({
                    "request_id": "q-1",
                    "session_id": "sess-1",
                    "tool_call_id": "tc-1",
                    "content": {"q1": "1", "q1_other": "Green", "q2": ["1"], "ok": true}
                })
            )
            .is_err()
        );
        // Out of range integer / duplicate uniqueItems / missing required `ok` fail.
        assert!(
            reply(
                &event,
                json!({
                    "request_id": "q-1",
                    "session_id": "sess-1",
                    "tool_call_id": "tc-1",
                    "content": {"q1": "1", "q2": ["1"], "ok": true, "count": 99}
                })
            )
            .is_err()
        );
        assert!(
            reply(
                &event,
                json!({
                    "request_id": "q-1",
                    "session_id": "sess-1",
                    "tool_call_id": "tc-1",
                    "content": {"q1": "1", "q2": ["1", "1"], "ok": true}
                })
            )
            .is_err()
        );
        assert!(
            reply(
                &event,
                json!({
                    "request_id": "q-1",
                    "session_id": "sess-1",
                    "tool_call_id": "tc-1",
                    "content": {"q1": "1", "q2": ["1"]}
                })
            )
            .is_err()
        );

        // Decline and cancel work and reject non-null content.
        for act in ["decline", "cancel"] {
            let res = reply(
                &event,
                json!({"request_id": "q-1", "session_id": "sess-1", "tool_call_id": "tc-1", "action": act}),
            )
            .unwrap();
            assert_eq!(res, json!({"action": act}));
            assert!(
                reply(
                    &event,
                    json!({"request_id": "q-1", "session_id": "sess-1", "tool_call_id": "tc-1", "action": act, "content": {"q1": "1"}})
                )
                .is_err()
            );
        }

        // URL mode elicitation parses cleanly and rejects content.
        let url_req = ClientRequest {
            id: RpcRequestId::Integer(7),
            method: "elicitation/create".into(),
            params: Some(json!({
                "sessionId": "sess-1",
                "elicitationId": "el-url-1",
                "mode": "url",
                "message": "Open auth page",
                "url": "https://127.0.0.1:8443/auth"
            })),
        };
        let url_event = parse_question_event("sess-1", &url_req).unwrap();
        assert_eq!(url_event["mode"], "url");
        assert_eq!(url_event["url"], "https://127.0.0.1:8443/auth");
        assert!(url_event["tool_call_id"].is_null());
        assert_eq!(
            reply(
                &url_event,
                json!({"request_id": 7, "session_id": "sess-1", "action": "accept"})
            )
            .unwrap(),
            json!({"action": "accept"})
        );
        assert!(
            reply(
                &url_event,
                json!({"request_id": 7, "session_id": "sess-1", "action": "accept", "content": {}})
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_unsupported_question_schemas_and_malformed_requests() {
        let bad_prop = ClientRequest {
            id: RpcRequestId::Integer(1),
            method: "elicitation/create".into(),
            params: Some(json!({
                "sessionId": "sess-1",
                "toolCallId": "tc-1",
                "mode": "form",
                "requestedSchema": {
                    "type": "object",
                    "properties": {"nested": {"type": "object"}}
                }
            })),
        };
        assert!(parse_question_event("sess-1", &bad_prop).is_err());

        let bad_url = ClientRequest {
            id: RpcRequestId::Integer(2),
            method: "elicitation/create".into(),
            params: Some(json!({
                "sessionId": "sess-1",
                "elicitationId": "el-2",
                "mode": "url",
                "url": ""
            })),
        };
        assert!(parse_question_event("sess-1", &bad_url).is_err());
    }
}
