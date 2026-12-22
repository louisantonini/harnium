//! Daemon socket transport for Codex turn steering and interruption (`0.179.0`).
//!
//! Connects the typed `turn/steer` and `turn/interrupt` RPC definitions in [`super::rpc`] to the
//! explicit local Unix daemon socket client ([`DaemonClient`]) without auto-starting a daemon or
//! probing default user socket paths.

use super::rpc::{
    TurnControlError, TurnInterruptOutcome, TurnInterruptRequest, TurnInterruptResponse,
    TurnLifecycleEvent, TurnStatus, TurnSteerOutcome, TurnSteerRequest, TurnSteerResponse,
    TurnTarget, parse_turn_notification,
};
use crate::core::{Output, Result, contract::*};
use crate::harnesses::codex::interfaces::app_server::{
    Notification as AppServerNotification, RpcRequest, RpcResponse,
};
use crate::harnesses::codex::interfaces::daemon::{
    DaemonClient, Error as DaemonError, Notification as DaemonNotification,
};
use clap::Arg;
use crate::core::Inputs;
use serde_json::{Value, json};
use std::fmt;
use std::time::{Duration, Instant};

pub const STEER_SELECTOR: &str = "turn/steer";
pub const INTERRUPT_SELECTOR: &str = "turn/interrupt";

const INTERRUPT_READBACK_TIMEOUT: Duration = Duration::from_secs(2);
const INTERRUPT_READBACK_POLL: Duration = Duration::from_millis(25);

const DAEMON_SHAPE: Shape = Shape::Object(&[
    ("socket", Shape::String),
    ("version", Shape::String),
    ("user_agent", Shape::String),
    ("codex_home", Shape::String),
    ("platform_family", Shape::String),
    ("platform_os", Shape::String),
]);

pub const STEER_RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("turn_id", Shape::String),
    ("daemon", DAEMON_SHAPE),
]);

pub const INTERRUPT_RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("turn_id", Shape::String),
    ("terminal_status", Shape::String),
    ("daemon", DAEMON_SHAPE),
]);

/// Errors produced when executing typed turn controls over [`DaemonClient`].
#[derive(Debug)]
pub enum DaemonTurnError {
    Control(TurnControlError),
    Daemon(DaemonError),
}

impl fmt::Display for DaemonTurnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Control(err) => write!(f, "{err}"),
            Self::Daemon(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for DaemonTurnError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Control(err) => Some(err),
            Self::Daemon(err) => Some(err),
        }
    }
}

impl From<TurnControlError> for DaemonTurnError {
    fn from(err: TurnControlError) -> Self {
        Self::Control(err)
    }
}

impl From<DaemonError> for DaemonTurnError {
    fn from(err: DaemonError) -> Self {
        Self::Daemon(err)
    }
}

pub fn handles(selector: &str) -> bool {
    matches!(selector, STEER_SELECTOR | INTERRUPT_SELECTOR)
}

pub fn steer_args() -> Vec<Arg> {
    vec![
        super::super::socket_arg(),
        super::super::thread_arg(),
        option("turn", "TURN_ID")
            .required(true)
            .help("Active turn ID to steer (retain the ID returned by turn start for ephemeral threads)"),
        option("client-message-id", "ID")
            .help("Optional caller-supplied clientUserMessageId for correlation"),
        positional("INPUT")
            .help("Non-empty steering text to append to the in-flight turn"),
    ]
}

pub fn interrupt_args() -> Vec<Arg> {
    vec![
        super::super::socket_arg(),
        super::super::thread_arg(),
        option("turn", "TURN_ID")
            .required(true)
            .help("Active turn ID to interrupt (find via `harnctl codex app-server turn status`)"),
    ]
}

pub fn validate_args(selector: &str, matches: &Inputs) -> Result<()> {
    match selector {
        STEER_SELECTOR => {
            let _ = parse_steer_request(matches)?;
            Ok(())
        }
        INTERRUPT_SELECTOR => {
            let _ = parse_interrupt_request(matches)?;
            Ok(())
        }
        other => Err(format!("unsupported daemon turn selector `{other}`").into()),
    }
}

pub fn parse_steer_request(matches: &Inputs) -> Result<TurnSteerRequest> {
    let target = parse_target(matches)?;
    let input = matches
        .text("INPUT")
        .ok_or("missing steering INPUT")?;
    let mut request = TurnSteerRequest::text(target, input.clone());
    if let Some(client_id) = matches.text("client-message-id") {
        request = request.with_client_user_message_id(client_id.clone());
    }
    request.validate()?;
    Ok(request)
}

pub fn parse_interrupt_request(matches: &Inputs) -> Result<TurnInterruptRequest> {
    let target = parse_target(matches)?;
    let request = TurnInterruptRequest::new(target);
    request.validate()?;
    Ok(request)
}

fn parse_target(matches: &Inputs) -> Result<TurnTarget> {
    let thread_id = matches
        .text("thread")
        .ok_or("missing --thread THREAD_ID")?;
    let turn_id = matches
        .text("turn")
        .ok_or("missing --turn TURN_ID")?;
    Ok(TurnTarget::new(thread_id.clone(), turn_id.clone())?)
}

/// Steer an explicitly targeted active turn over an explicit local daemon socket (`turn/steer`).
///
/// Validates target and input locally before issuing the RPC, and verifies that the daemon's
/// acknowledged `turnId` matches `request.target.expected_turn_id`.
pub fn steer_turn_daemon(
    client: &mut DaemonClient,
    request: &TurnSteerRequest,
) -> std::result::Result<TurnSteerOutcome, DaemonTurnError> {
    request.validate()?;
    let raw = client.request_raw(TurnSteerRequest::METHOD, request.params())?;
    let response = TurnSteerResponse::from_json(raw).map_err(TurnControlError::from)?;
    if response.turn_id != request.target.expected_turn_id {
        return Err(TurnControlError::TurnIdMismatch {
            expected: request.target.expected_turn_id.clone(),
            actual: response.turn_id,
        }
        .into());
    }
    Ok(TurnSteerOutcome {
        thread_id: request.target.thread_id.clone(),
        turn_id: response.turn_id,
    })
}

/// Interrupt an explicitly targeted active turn over an explicit local daemon socket (`turn/interrupt`).
///
/// Validates target locally (rejecting empty `turn_id` so Codex's untargeted startup interrupt
/// fallback can never be triggered), sends `turn/interrupt`, strictly validates the empty response
/// object, and confirms that the exact target turn reached `TurnStatus::Interrupted` (either via a
/// matching `turn/completed` notification or via `thread/read` readback on the same daemon).
/// Fails closed if the turn completed/failed instead or if interruption cannot be confirmed.
pub fn interrupt_turn_daemon(
    client: &mut DaemonClient,
    request: &TurnInterruptRequest,
) -> std::result::Result<TurnInterruptOutcome, DaemonTurnError> {
    request.validate()?;
    // A new connection cannot confirm an ephemeral turn through history after dispatch.
    client.read_persisted_thread(&request.target.thread_id)?;
    let raw = client.request_raw(TurnInterruptRequest::METHOD, request.params())?;
    let _ = TurnInterruptResponse::from_json(raw).map_err(TurnControlError::from)?;
    let thread_id = &request.target.thread_id;
    let turn_id = &request.target.expected_turn_id;

    if let Some(status) = find_terminal_status(&client.drain_notifications(), thread_id, turn_id)
        .map_err(TurnControlError::from)?
    {
        return verify_interrupted_status(thread_id, turn_id, status);
    }

    let deadline = Instant::now() + INTERRUPT_READBACK_TIMEOUT;
    loop {
        let raw_thread = client.read_thread(thread_id, true)?;
        if let Some(status) =
            find_terminal_status(&client.drain_notifications(), thread_id, turn_id)
                .map_err(TurnControlError::from)?
        {
            return verify_interrupted_status(thread_id, turn_id, status);
        }
        let observed = parse_thread_read_turn_status(&raw_thread, thread_id, turn_id)
            .map_err(TurnControlError::from)?;
        let last_status = match observed {
            Some(TurnStatus::Interrupted) => {
                return verify_interrupted_status(thread_id, turn_id, TurnStatus::Interrupted);
            }
            Some(status @ (TurnStatus::Completed | TurnStatus::Failed)) => {
                return Err(TurnControlError::InterruptNotConfirmed {
                    turn_id: turn_id.clone(),
                    observed: Some(status),
                }
                .into());
            }
            other => other,
        };
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(TurnControlError::InterruptNotConfirmed {
                turn_id: turn_id.clone(),
                observed: last_status,
            }
            .into());
        };
        std::thread::sleep(remaining.min(INTERRUPT_READBACK_POLL));
    }
}

fn verify_interrupted_status(
    thread_id: &str,
    turn_id: &str,
    status: TurnStatus,
) -> std::result::Result<TurnInterruptOutcome, DaemonTurnError> {
    if status != TurnStatus::Interrupted {
        return Err(TurnControlError::InterruptNotConfirmed {
            turn_id: turn_id.to_owned(),
            observed: Some(status),
        }
        .into());
    }
    Ok(TurnInterruptOutcome {
        thread_id: thread_id.to_owned(),
        turn_id: turn_id.to_owned(),
        terminal_status: Some(status),
    })
}

fn parse_thread_read_turn_status(
    raw: &Value,
    expected_thread_id: &str,
    expected_turn_id: &str,
) -> std::result::Result<
    Option<TurnStatus>,
    crate::harnesses::codex::interfaces::app_server::Error,
> {
    use crate::harnesses::codex::interfaces::app_server::Error as AppError;

    let obj = raw
        .as_object()
        .ok_or_else(|| AppError::InvalidMessage("thread/read result must be an object".into()))?;
    let thread = obj.get("thread").and_then(Value::as_object).ok_or_else(|| {
        AppError::InvalidMessage("thread/read result missing object `thread`".into())
    })?;
    let thread_id = thread
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::InvalidMessage("thread/read result missing string `thread.id`".into())
        })?;
    if thread_id != expected_thread_id {
        return Err(AppError::InvalidMessage(format!(
            "thread/read returned unexpected thread id `{thread_id}` (expected `{expected_thread_id}`)"
        )));
    }
    let turns = thread.get("turns").and_then(Value::as_array).ok_or_else(|| {
        AppError::InvalidMessage("thread/read result missing array `thread.turns`".into())
    })?;
    for turn in turns.iter().rev() {
        let turn_obj = turn.as_object().ok_or_else(|| {
            AppError::InvalidMessage("thread/read `thread.turns` entries must be objects".into())
        })?;
        if turn_obj.get("id").and_then(Value::as_str) == Some(expected_turn_id) {
            let status_str = turn_obj
                .get("status")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AppError::InvalidMessage(
                        "thread/read matching turn missing string `status`".into(),
                    )
                })?;
            return Ok(Some(TurnStatus::from_str_value(status_str)?));
        }
    }
    Ok(None)
}

fn find_terminal_status(
    notifications: &[DaemonNotification],
    thread_id: &str,
    turn_id: &str,
) -> std::result::Result<Option<TurnStatus>, crate::harnesses::codex::interfaces::app_server::Error> {
    for notification in notifications {
        let converted = AppServerNotification {
            method: notification.method.clone(),
            params: notification.params.clone(),
        };
        if let Some(TurnLifecycleEvent::Completed(done)) = parse_turn_notification(&converted)?
            && done.thread_id == thread_id
            && done.turn_id == turn_id
        {
            return Ok(Some(done.status));
        }
    }
    Ok(None)
}

fn daemon_metadata(client: &DaemonClient) -> Value {
    let init = client.initialize_response();
    json!({
        "socket": client.socket_path().display().to_string(),
        "version": init.version,
        "user_agent": init.user_agent,
        "codex_home": init.codex_home,
        "platform_family": init.platform_family,
        "platform_os": init.platform_os,
    })
}

pub fn execute(client: &mut DaemonClient, selector: &str, matches: &Inputs) -> Result<Output> {
    match selector {
        STEER_SELECTOR => {
            let request = parse_steer_request(matches)?;
            let outcome = steer_turn_daemon(client, &request)?;
            Ok(Output::Json(json!({
                "thread_id": outcome.thread_id,
                "turn_id": outcome.turn_id,
                "daemon": daemon_metadata(client),
            })))
        }
        INTERRUPT_SELECTOR => {
            let request = parse_interrupt_request(matches)?;
            let outcome = interrupt_turn_daemon(client, &request)?;
            Ok(Output::Json(json!({
                "thread_id": outcome.thread_id,
                "turn_id": outcome.turn_id,
                "terminal_status": outcome.terminal_status.map(TurnStatus::as_str),
                "daemon": daemon_metadata(client),
            })))
        }
        other => Err(format!("unsupported daemon turn selector `{other}`").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{INTERRUPT, STEER};
    use super::*;

    fn parse_steer(args: &[&str]) -> Result<Inputs> {
        Ok(STEER
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(std::iter::once("app-server turn steer").chain(args.iter().copied())).map(crate::core::Inputs::from)?)
    }

    fn parse_interrupt(args: &[&str]) -> Result<Inputs> {
        Ok(INTERRUPT
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(std::iter::once("app-server turn interrupt").chain(args.iter().copied())).map(crate::core::Inputs::from)?)
    }

    #[test]
    fn steer_contract_requires_explicit_socket_thread_turn_and_input() {
        assert!(parse_steer(&[]).is_err());
        assert!(parse_steer(&["--socket", "/tmp/d.sock"]).is_err());
        assert!(parse_steer(&["--socket", "/tmp/d.sock", "--thread", "t1"]).is_err());
        assert!(
            parse_steer(&["--socket", "/tmp/d.sock", "--thread", "t1", "--turn", "u1"]).is_err()
        );

        let ok = parse_steer(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            "t1",
            "--turn",
            "u1",
            "--client-message-id",
            "msg_1",
            "focus on tests",
        ])
        .unwrap();
        let req = parse_steer_request(&ok).unwrap();
        assert_eq!(req.target.thread_id, "t1");
        assert_eq!(req.target.expected_turn_id, "u1");
        assert_eq!(req.client_user_message_id.as_deref(), Some("msg_1"));
        assert!(validate_args(STEER_SELECTOR, &ok).is_ok());

        for bad in [
            ["--socket", "/tmp/d.sock", "--thread", "", "--turn", "u1", "hi"],
            ["--socket", "/tmp/d.sock", "--thread", "t1", "--turn", "", "hi"],
            ["--socket", "/tmp/d.sock", "--thread", "t1", "--turn", "u1", "   "],
            ["--socket", "/tmp/d.sock", "--thread", " t1", "--turn", "u1", "hi"],
        ] {
            let m = parse_steer(&bad).unwrap();
            assert!(validate_args(STEER_SELECTOR, &m).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn interrupt_contract_requires_explicit_socket_thread_and_non_empty_turn() {
        assert!(parse_interrupt(&[]).is_err());
        assert!(parse_interrupt(&["--socket", "/tmp/d.sock", "--thread", "t1"]).is_err());

        let ok = parse_interrupt(&[
            "--socket",
            "/tmp/d.sock",
            "--thread",
            "t1",
            "--turn",
            "u1",
        ])
        .unwrap();
        let req = parse_interrupt_request(&ok).unwrap();
        assert_eq!(req.target.thread_id, "t1");
        assert_eq!(req.target.expected_turn_id, "u1");
        assert!(validate_args(INTERRUPT_SELECTOR, &ok).is_ok());

        for bad in [
            ["--socket", "/tmp/d.sock", "--thread", "", "--turn", "u1"],
            ["--socket", "/tmp/d.sock", "--thread", "t1", "--turn", ""],
            ["--socket", "/tmp/d.sock", "--thread", "t1", "--turn", "u1\n"],
        ] {
            let m = parse_interrupt(&bad).unwrap();
            assert!(validate_args(INTERRUPT_SELECTOR, &m).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn response_shapes_accept_expected_and_reject_malformed() {
        let daemon = json!({
            "socket": "/tmp/daemon.sock",
            "version": "0.179.0",
            "user_agent": "harnctl/0.179.0",
            "codex_home": "/tmp/codex_home",
            "platform_family": "unix",
            "platform_os": "macos",
        });

        let steer_ok = json!({
            "thread_id": "thr-1",
            "turn_id": "turn-1",
            "daemon": daemon,
        });
        assert!(STEER_RESPONSE_SHAPE.accepts(&steer_ok));
        assert!(!STEER_RESPONSE_SHAPE.accepts(&json!({"thread_id": "thr-1"})));

        let interrupt_null = json!({
            "thread_id": "thr-1",
            "turn_id": "turn-1",
            "terminal_status": null,
            "daemon": daemon,
        });
        assert!(!INTERRUPT_RESPONSE_SHAPE.accepts(&interrupt_null));

        let interrupt_status = json!({
            "thread_id": "thr-1",
            "turn_id": "turn-1",
            "terminal_status": "interrupted",
            "daemon": daemon,
        });
        assert!(INTERRUPT_RESPONSE_SHAPE.accepts(&interrupt_status));

        let interrupt_bad = json!({
            "thread_id": "thr-1",
            "turn_id": "turn-1",
            "terminal_status": 42,
            "daemon": daemon,
        });
        assert!(!INTERRUPT_RESPONSE_SHAPE.accepts(&interrupt_bad));
    }
}
