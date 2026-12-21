use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::claude::bindings::launch::uuid;
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::time::Duration;

const IMPLEMENTATION: &Implementation = &Implementation {
    id: "inspector",
    mechanism: crate::core::Mechanism::UnixSocket,
    custom: true,
    target: Target::Socket(include_str!("subagent_send_message.js")),
};

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("accepted", Shape::Boolean),
    ("agent_id", Shape::String),
]);

fn arguments() -> Vec<Arg> {
    vec![
        crate::harnesses::claude::bindings::inspector_socket_arg(),
        option("instance", "ID").help(
            "Optional live interactive instance ID (from `registry session discover`) to verify socket PID and session ownership",
        ),
        option("session", "PARENT_SESSION_UUID")
            .required(true)
            .help("Parent interactive session UUID owning the local child subagent"),
        option("agent", "CHILD_AGENT_ID").required(true).help(
            "Local child agent ID (e.g. a<16-hex> or a<prefix>-<16-hex>, from `runtime inspect subagents.details`)",
        ),
        option("text", "TEXT")
            .required(true)
            .allow_hyphen_values(true)
            .help("Non-empty message text to deliver to the local child subagent"),
    ]
}

pub const SEND_MESSAGE: Binding = Binding::new(
    "subagent.send-message",
    "Send plain text to an ordinary local child subagent of the active session via native SendMessage dispatch (experimental)",
    "Claude runtime · SendMessageTool (validateInput, checkPermissions, call) via Bun session binding",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime subagent send-message",
    args: arguments,
    effect: Effect::Submit,
    response: Response::Json(RESPONSE_SHAPE),
});

pub fn handles(op: &Binding) -> bool {
    op.name == SEND_MESSAGE.name
}

pub fn validate_session_uuid(raw: &str) -> Result<()> {
    if !uuid(raw) {
        return Err("expected parent session UUID".into());
    }
    Ok(())
}

pub fn validate_local_agent_id(raw: &str) -> Result<()> {
    let valid = (|| {
        let rest = raw.strip_prefix('a')?;
        if rest.len() == 16 {
            return rest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                .then_some(());
        }
        let (prefix, hex) = rest.rsplit_once('-')?;
        if !(1..=63).contains(&prefix.len()) || hex.len() != 16 {
            return None;
        }
        let ok_prefix = prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
        let ok_hex = hex
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        (ok_prefix && ok_hex).then_some(())
    })();
    if valid.is_none() {
        return Err("invalid local child agent id".into());
    }
    Ok(())
}

pub fn validate_text(raw: &str) -> Result<()> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err("expected non-empty message text".into());
    }
    Ok(())
}

pub fn validate_request(options: &ArgMatches, instance_row: Option<&Value>) -> Result<()> {
    let session = options
        .get_one::<String>("session")
        .ok_or("missing session")?;
    validate_session_uuid(session)?;
    let agent = options.get_one::<String>("agent").ok_or("missing agent")?;
    validate_local_agent_id(agent)?;
    let text = options.get_one::<String>("text").ok_or("missing text")?;
    validate_text(text)?;

    if let Some(row) = instance_row {
        if row["kind"].as_str() != Some("interactive") {
            return Err("instance does not refer to a live Claude session".into());
        }
        if row["sessionId"]
            .as_str()
            .is_none_or(|row_sid| !row_sid.eq_ignore_ascii_case(session))
        {
            return Err("instance session does not match requested parent session".into());
        }
    }
    Ok(())
}

fn checked(value: Value, expected_agent_id: &str) -> Result<Value> {
    if let Some(reason) = value["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    if !RESPONSE_SHAPE.accepts(&value)
        || value["accepted"] != true
        || value["agent_id"].as_str() != Some(expected_agent_id)
    {
        return Err("subagent send-message outcome unknown, inspect before retrying".into());
    }
    Ok(value)
}

pub fn execute(
    conn: &mut Inspector,
    op: &Binding,
    script: &str,
    options: &ArgMatches,
    instance_row: Option<&Value>,
) -> Result<Output> {
    if op.name != SEND_MESSAGE.name {
        return Err("unsupported subagent send-message operation".into());
    }
    validate_request(options, instance_row)?;

    let session = options.get_one::<String>("session").unwrap();
    let agent = options.get_one::<String>("agent").unwrap();
    let text = options.get_one::<String>("text").unwrap();

    let value = conn.call_global_async(
        script,
        json!({
            "sessionId": session,
            "agentId": agent,
            "text": text,
        }),
        Duration::from_secs(10),
    )?;
    checked(value, agent).map(Output::Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_requires_socket_session_agent_text_and_allows_optional_instance() {
        let parser = SEND_MESSAGE.contract.unwrap().parser();
        let sid = "11111111-2222-4333-8444-555555555555";
        let aid = "a09ee552199b8e49d";

        let ok = parser
            .clone()
            .try_get_matches_from([
                "runtime subagent send-message",
                "--socket",
                "/tmp/s.sock",
                "--session",
                sid,
                "--agent",
                aid,
                "--text",
                "follow up",
            ])
            .unwrap();
        assert_eq!(ok.get_one::<String>("session").map(String::as_str), Some(sid));
        assert_eq!(ok.get_one::<String>("agent").map(String::as_str), Some(aid));
        assert_eq!(ok.get_one::<String>("text").map(String::as_str), Some("follow up"));
        assert_eq!(ok.get_one::<String>("instance"), None);

        let with_instance = parser
            .clone()
            .try_get_matches_from([
                "runtime subagent send-message",
                "--socket",
                "/tmp/s.sock",
                "--instance",
                "interactive:123:11111111-2222-4333-8444-555555555555",
                "--session",
                sid,
                "--agent",
                aid,
                "--text",
                "follow up",
            ])
            .unwrap();
        assert!(with_instance.get_one::<String>("instance").is_some());

        for missing in [
            vec![
                "runtime subagent send-message",
                "--session",
                sid,
                "--agent",
                aid,
                "--text",
                "hi",
            ],
            vec![
                "runtime subagent send-message",
                "--socket",
                "/tmp/s.sock",
                "--agent",
                aid,
                "--text",
                "hi",
            ],
            vec![
                "runtime subagent send-message",
                "--socket",
                "/tmp/s.sock",
                "--session",
                sid,
                "--text",
                "hi",
            ],
            vec![
                "runtime subagent send-message",
                "--socket",
                "/tmp/s.sock",
                "--session",
                sid,
                "--agent",
                aid,
            ],
        ] {
            assert!(parser.clone().try_get_matches_from(missing).is_err());
        }
    }

    #[test]
    fn validates_session_agent_text_and_instance_matching() {
        let sid = "11111111-2222-4333-8444-555555555555";
        let other_sid = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

        assert!(validate_session_uuid(sid).is_ok());
        for bad in ["", "main", "123", "11111111-2222-4333-8444-55555555555"] {
            assert!(validate_session_uuid(bad).is_err(), "{bad:?}");
        }

        for ok in [
            "a09ee552199b8e49d",
            "aexplore-0123456789abcdef",
            "aworker_1-fedcba9876543210",
        ] {
            assert!(validate_local_agent_id(ok).is_ok(), "{ok:?}");
        }
        let overlong = format!("a{}-0123456789abcdef", "x".repeat(64));
        for bad in [
            "",
            "main",
            "default",
            "*",
            "worker",
            "researcher@team",
            "a-0123456789abcdef",
            "a09ee552199b8e49",
            "a09ee552199b8e49df",
            "A09ee552199b8e49d",
            "a09ee552199b8e49D",
            "../a09ee552199b8e49d",
            "a/b-0123456789abcdef",
            sid,
            &overlong,
        ] {
            assert!(validate_local_agent_id(bad).is_err(), "{bad:?}");
        }

        for bad_text in ["", "   ", "\n\t", "bad\0text"] {
            assert!(validate_text(bad_text).is_err(), "{bad_text:?}");
        }
        for ok_text in ["hello", "/status", "!echo", "-hyphen-ok", "O'Brien $probe 🎨"] {
            assert!(validate_text(ok_text).is_ok(), "{ok_text:?}");
        }

        let parser = SEND_MESSAGE.contract.unwrap().parser();
        let matches = parser
            .try_get_matches_from([
                "runtime subagent send-message",
                "--socket",
                "/tmp/s.sock",
                "--session",
                sid,
                "--agent",
                "a09ee552199b8e49d",
                "--text",
                "hi",
            ])
            .unwrap();
        assert!(
            validate_request(
                &matches,
                Some(&json!({"kind": "interactive", "sessionId": sid}))
            )
            .is_ok()
        );
        assert!(
            validate_request(
                &matches,
                Some(&json!({"kind": "interactive", "sessionId": other_sid}))
            )
            .is_err()
        );
        assert!(
            validate_request(
                &matches,
                Some(&json!({"kind": "background", "sessionId": sid}))
            )
            .is_err()
        );
    }

    #[test]
    fn checked_rejects_errors_mismatches_and_malformed_shapes() {
        let aid = "a09ee552199b8e49d";
        assert_eq!(
            checked(json!({"error": "target child subagent was stopped"}), aid)
                .unwrap_err()
                .to_string(),
            "target child subagent was stopped"
        );
        assert!(checked(json!({"accepted": true, "agent_id": aid}), aid).is_ok());
        assert!(checked(json!({"accepted": false, "agent_id": aid}), aid).is_err());
        assert!(checked(json!({"accepted": true, "agent_id": "a1111111111111111"}), aid).is_err());
        assert!(checked(json!({"accepted": true}), aid).is_err());
        assert!(checked(Value::Null, aid).is_err());
    }
}
