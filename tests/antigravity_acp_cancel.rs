//! Synthetic local-mock integration tests for guarded Antigravity ACP prompt cancellation
//! (`capabilities::acp_cancel` + `interfaces::acp::AcpClient::request_interruptible`).
//!
//! Verification scope: synthetic local Python stdio mock process only. Never invokes `agy` or
//! `antigravity`, never accesses host user sessions or external networks, performs no external
//! PID control or attachment, and makes no live TUI synchrony claim.

#[path = "../src/harnesses/antigravity/interfaces"]
mod interfaces {
    #[allow(dead_code)]
    pub mod acp;
}

#[path = "../src/harnesses/antigravity/capabilities"]
mod capabilities {
    #[allow(dead_code)]
    pub mod acp_cancel;
    #[allow(dead_code)]
    pub mod acp_session;
    #[allow(dead_code)]
    pub mod acp_turn;
}

#[allow(dead_code)]
#[path = "../src/harnesses/antigravity/acp_runtime.rs"]
mod acp_runtime;

use acp_runtime::AcpSessionRuntime;
use capabilities::acp_cancel::{
    AcpCancelError, CancelConfig, CancelConfirmation, CancelDisposition, ManualInterruptGuard,
    SigintGuard, VERIFICATION_SCOPE, prompt_with_manual_cancel, prompt_with_sigint_cancel,
};
use capabilities::acp_session::SessionNewRequest;
use capabilities::acp_turn::{PromptRequest, StopReason, TurnOutcome};
use interfaces::acp::{Config, Error as RpcError};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn mock_python_command(script: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-u", "-c", script]);
    cmd
}

fn fast_config() -> Config {
    Config {
        timeout: Duration::from_secs(4),
        shutdown_timeout: Duration::from_secs(2),
        ..Config::default()
    }
}

struct TempFile(PathBuf);

impl TempFile {
    fn new(tag: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "harnctl-ag-cancel-{tag}-{}-{stamp}",
            std::process::id()
        ));
        Self(path)
    }

    fn path_str(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn mock_acp_server_script(mode: &str, marker_path: &str, log_path: &str) -> String {
    format!(
        r#"
import json, sys, time, threading

MODE = {mode:?}
MARKER = {marker_path:?}
LOG = {log_path:?}

write_lock = threading.Lock()
log_events = []

def send(obj):
    with write_lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def record(event):
    log_events.append(event)
    with open(LOG, "w") as f:
        json.dump(log_events, f)

cancel_event = threading.Event()
cancel_sessions = []
prompt_req_id = None
prompt_session_id = None

def prompt_worker(req_id, session_id):
    send({{
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {{
            "sessionId": session_id,
            "update": {{
                "sessionUpdate": "agent_message_chunk",
                "content": {{"type": "text", "text": "partial "}}
            }}
        }}
    }})
    with open(MARKER, "w") as f:
        f.write("prompt_in_flight")

    if MODE == "normal":
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": session_id,
                "update": {{
                    "sessionUpdate": "agent_message_chunk",
                    "content": {{"type": "text", "text": "complete"}}
                }}
            }}
        }})
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
        return

    if MODE == "raced_complete":
        cancel_event.wait(timeout=3.0)
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": session_id,
                "update": {{
                    "sessionUpdate": "agent_message_chunk",
                    "content": {{"type": "text", "text": "finished-anyway"}}
                }}
            }}
        }})
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
        return

    if MODE == "ignore_cancel":
        time.sleep(5.0)
        return

    if MODE == "eof_on_cancel":
        cancel_event.wait(timeout=3.0)
        sys.stdout.close()
        return

    if MODE == "internal_error_on_cancel":
        cancel_event.wait(timeout=3.0)
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {{"code": -32603, "message": "internal server error"}}
        }})
        return

    if MODE == "rpc_32800_on_cancel":
        cancel_event.wait(timeout=3.0)
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {{"code": -32800, "message": "request cancelled"}}
        }})
        return

    # Default: confirm via stopReason == "cancelled"
    cancel_event.wait(timeout=3.0)
    time.sleep(0.05)
    send({{
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {{
            "sessionId": session_id,
            "update": {{
                "sessionUpdate": "agent_message_chunk",
                "content": {{"type": "text", "text": "tail"}}
            }}
        }}
    }})
    send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "cancelled"}}}})

worker = None

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {{}}
    record({{"method": method, "id": req_id, "params": params}})

    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{
                    "name": "Antigravity ACP Server",
                    "version": "1.5.31"
                }},
                "agentCapabilities": {{
                    "loadSession": True,
                    "sessionCapabilities": {{
                        "resume": {{}},
                        "close": {{}},
                        "load": {{}},
                        "list": {{}},
                        "additionalDirectories": {{}},
                        "fork": {{}}
                    }}
                }}
            }}
        }})
    elif method == "session/new":
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "sessionId": "ag-sess-cancel-1"
            }}
        }})
    elif method == "session/prompt":
        prompt_req_id = req_id
        prompt_session_id = params.get("sessionId")
        worker = threading.Thread(
            target=prompt_worker,
            args=(prompt_req_id, prompt_session_id),
            daemon=True,
        )
        worker.start()
    elif method == "session/cancel":
        cancel_sessions.append(params.get("sessionId"))
        cancel_event.set()
    else:
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {{"code": -32601, "message": f"unknown method {{method}}"}}
        }})

if worker is not None:
    worker.join(timeout=0.5)
"#
    )
}

#[test]
fn verification_scope_is_truthful_synthetic_only() {
    assert!(VERIFICATION_SCOPE.contains("synthetic"));
    assert!(VERIFICATION_SCOPE.contains("no live Antigravity CLI"));
    assert!(VERIFICATION_SCOPE.contains("no external PID control"));
    assert!(VERIFICATION_SCOPE.contains("no TUI synchrony"));
}

static SIGNAL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn normal_prompt_without_sigint_completes_without_sending_cancel() {
    let _lock = SIGNAL_LOCK.lock().unwrap();
    let marker = TempFile::new("normal-marker");
    let log = TempFile::new("normal-log");
    let script = mock_acp_server_script("normal", &marker.path_str(), &log.path_str());

    let mut runtime =
        AcpSessionRuntime::connect(mock_python_command(&script), fast_config()).expect("connect");
    let created = runtime
        .session_new(&SessionNewRequest::new("/tmp/ws-normal"))
        .expect("session/new");
    let prompt = PromptRequest::text(&created.session_id, "hello").expect("prompt");

    let report = prompt_with_sigint_cancel(&mut runtime, &prompt, CancelConfig::default())
        .expect("guarded prompt");

    assert!(!report.cancel_sent);
    assert!(!report.cancel_confirmed);
    assert!(!report.is_cancelled());
    assert_eq!(report.disposition, CancelDisposition::NotRequested);
    assert_eq!(report.stop_reason_str(), Some("end_turn"));
    assert_eq!(report.turn.live.agent_text, "partial complete");

    let status = runtime.shutdown().expect("shutdown");
    assert!(status.success());

    let logged: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&log.0).expect("log")).expect("json");
    let cancels: Vec<_> = logged
        .as_array()
        .expect("array")
        .iter()
        .filter(|e| e["method"] == "session/cancel")
        .collect();
    assert!(cancels.is_empty(), "must not send spurious session/cancel");
}

#[test]
fn real_local_sigint_sends_single_session_cancel_and_confirms_stop_reason_cancelled() {
    let _lock = SIGNAL_LOCK.lock().unwrap();
    let marker = TempFile::new("sigint-stop-marker");
    let log = TempFile::new("sigint-stop-log");
    let script = mock_acp_server_script("cancel_stop_reason", &marker.path_str(), &log.path_str());

    let mut runtime =
        AcpSessionRuntime::connect(mock_python_command(&script), fast_config()).expect("connect");
    let created = runtime
        .session_new(&SessionNewRequest::new("/tmp/ws-sigint"))
        .expect("session/new");
    let prompt = PromptRequest::text(&created.session_id, "long task").expect("prompt");

    let marker_path = marker.0.clone();
    let pid = std::process::id() as libc::pid_t;
    let sender = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if marker_path.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(marker_path.exists(), "prompt never became in-flight");
        // Send two local SIGINTs back-to-back while the prompt is in-flight and
        // SigintGuard is active, verifying session/cancel is dispatched at most once.
        // SAFETY: sending SIGINT to our own process while SigintGuard is installed.
        unsafe {
            libc::kill(pid, libc::SIGINT);
            libc::kill(pid, libc::SIGINT);
        }
    });

    let report = prompt_with_sigint_cancel(
        &mut runtime,
        &prompt,
        CancelConfig::from_grace_ms(2000).expect("config"),
    )
    .expect("cancelled prompt");
    sender.join().expect("sender thread");

    assert!(report.cancel_sent);
    assert!(report.cancel_confirmed);
    assert!(report.is_cancelled());
    assert_eq!(report.stop_reason_str(), Some("cancelled"));
    assert_eq!(
        report.disposition,
        CancelDisposition::ConfirmedCancelled {
            confirmation: CancelConfirmation::StopReasonCancelled,
        }
    );
    assert!(report.turn.cancel_requested);
    assert!(matches!(
        report.turn.outcome,
        Some(TurnOutcome::Cancelled {
            client_requested: true,
            ..
        })
    ));
    assert_eq!(report.turn.live.agent_text, "partial tail");

    // Verify SigintGuard restored cleanly and can be reinstalled.
    let reinstall = SigintGuard::install().expect("guard restored cleanly");
    drop(reinstall);

    let status = runtime.shutdown().expect("shutdown");
    assert!(status.success());

    let logged: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&log.0).expect("log")).expect("json");
    let cancels: Vec<_> = logged
        .as_array()
        .expect("array")
        .iter()
        .filter(|e| e["method"] == "session/cancel")
        .collect();
    assert_eq!(cancels.len(), 1, "session/cancel must be sent exactly once");
    assert_eq!(cancels[0]["id"], serde_json::Value::Null);
    assert_eq!(cancels[0]["params"]["sessionId"], created.session_id);
}

#[test]
fn real_local_sigint_confirms_rpc_32800_request_cancelled() {
    let _lock = SIGNAL_LOCK.lock().unwrap();
    let marker = TempFile::new("sigint-32800-marker");
    let log = TempFile::new("sigint-32800-log");
    let script =
        mock_acp_server_script("rpc_32800_on_cancel", &marker.path_str(), &log.path_str());

    let mut runtime =
        AcpSessionRuntime::connect(mock_python_command(&script), fast_config()).expect("connect");
    let created = runtime
        .session_new(&SessionNewRequest::new("/tmp/ws-32800"))
        .expect("session/new");
    let prompt = PromptRequest::text(&created.session_id, "cancel via rpc").expect("prompt");

    let marker_path = marker.0.clone();
    let pid = std::process::id() as libc::pid_t;
    let sender = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !marker_path.exists() {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(marker_path.exists());
        // SAFETY: sending SIGINT to our own process while SigintGuard is installed.
        unsafe {
            libc::kill(pid, libc::SIGINT);
        }
    });

    let report = prompt_with_sigint_cancel(
        &mut runtime,
        &prompt,
        CancelConfig::from_grace_ms(2000).expect("config"),
    )
    .expect("32800 cancelled prompt");
    sender.join().expect("sender");

    assert!(report.cancel_sent);
    assert!(report.cancel_confirmed);
    assert_eq!(report.stop_reason_str(), Some("cancelled"));
    assert_eq!(
        report.disposition,
        CancelDisposition::ConfirmedCancelled {
            confirmation: CancelConfirmation::RpcRequestCancelled {
                code: -32800,
                message: "request cancelled".into(),
            },
        }
    );
    assert_eq!(report.turn.live.agent_text, "partial ");
    let _ = runtime.shutdown();
}

#[test]
fn interrupt_raced_with_completion_reports_cancel_unconfirmed_truthfully() {
    let marker = TempFile::new("raced-marker");
    let log = TempFile::new("raced-log");
    let script = mock_acp_server_script("raced_complete", &marker.path_str(), &log.path_str());

    let mut runtime =
        AcpSessionRuntime::connect(mock_python_command(&script), fast_config()).expect("connect");
    let created = runtime
        .session_new(&SessionNewRequest::new("/tmp/ws-raced"))
        .expect("session/new");
    let prompt = PromptRequest::text(&created.session_id, "race").expect("prompt");

    let (guard, trigger) = ManualInterruptGuard::pair().expect("manual guard");
    let marker_path = marker.0.clone();
    let sender = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !marker_path.exists() {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(marker_path.exists());
        trigger.trigger();
    });

    let report = prompt_with_manual_cancel(
        &mut runtime,
        &prompt,
        &guard,
        CancelConfig::from_grace_ms(2000).expect("config"),
    )
    .expect("raced completion");
    sender.join().expect("sender");

    assert!(report.cancel_sent);
    assert!(!report.cancel_confirmed);
    assert!(!report.is_cancelled());
    assert_eq!(report.stop_reason_str(), Some("end_turn"));
    assert_eq!(
        report.disposition,
        CancelDisposition::RacedWithCompletion {
            stop_reason: StopReason::EndTurn,
        }
    );
    assert_eq!(report.turn.live.agent_text, "partial finished-anyway");
    let _ = runtime.shutdown();
}

#[test]
fn fails_closed_when_server_ignores_cancel_and_poisons_transport() {
    let marker = TempFile::new("ignore-marker");
    let log = TempFile::new("ignore-log");
    let script = mock_acp_server_script("ignore_cancel", &marker.path_str(), &log.path_str());

    let mut runtime =
        AcpSessionRuntime::connect(mock_python_command(&script), fast_config()).expect("connect");
    let created = runtime
        .session_new(&SessionNewRequest::new("/tmp/ws-ignore"))
        .expect("session/new");
    let prompt = PromptRequest::text(&created.session_id, "hang").expect("prompt");

    let (guard, trigger) = ManualInterruptGuard::pair().expect("manual guard");
    let marker_path = marker.0.clone();
    let sender = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !marker_path.exists() {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(marker_path.exists());
        trigger.trigger();
    });

    let started = Instant::now();
    let err = prompt_with_manual_cancel(
        &mut runtime,
        &prompt,
        &guard,
        CancelConfig::from_grace_ms(250).expect("config"),
    )
    .expect_err("must fail closed on unconfirmed cancel timeout");
    sender.join().expect("sender");

    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancel grace timeout must bound wait, took {:?}",
        started.elapsed()
    );
    assert!(
        matches!(err, AcpCancelError::CancelUnconfirmed { .. }),
        "expected CancelUnconfirmed, got {err:?}"
    );

    // Transport must be poisoned so follow-up requests fail closed with Error::Closed.
    let followup = runtime.client_mut().request("session/list", None);
    assert!(matches!(followup, Err(RpcError::Closed)));
}

#[test]
fn fails_closed_when_server_eof_or_internal_error_after_cancel() {
    for mode in ["eof_on_cancel", "internal_error_on_cancel"] {
        let marker = TempFile::new(mode);
        let log = TempFile::new(&format!("{mode}-log"));
        let script = mock_acp_server_script(mode, &marker.path_str(), &log.path_str());

        let mut runtime = AcpSessionRuntime::connect(mock_python_command(&script), fast_config())
            .expect("connect");
        let created = runtime
            .session_new(&SessionNewRequest::new("/tmp/ws-fail"))
            .expect("session/new");
        let prompt = PromptRequest::text(&created.session_id, "fail").expect("prompt");

        let (guard, trigger) = ManualInterruptGuard::pair().expect("manual guard");
        let marker_path = marker.0.clone();
        let sender = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline && !marker_path.exists() {
                thread::sleep(Duration::from_millis(10));
            }
            assert!(marker_path.exists());
            trigger.trigger();
        });

        let err = prompt_with_manual_cancel(
            &mut runtime,
            &prompt,
            &guard,
            CancelConfig::from_grace_ms(1000).expect("config"),
        )
        .expect_err("must fail closed");
        sender.join().expect("sender");
        assert!(
            matches!(err, AcpCancelError::CancelUnconfirmed { .. }),
            "mode {mode}: expected CancelUnconfirmed, got {err:?}"
        );
    }
}

#[test]
fn pre_triggered_interrupt_aborts_before_prompt_without_spurious_cancel() {
    let marker = TempFile::new("pre-marker");
    let log = TempFile::new("pre-log");
    let script = mock_acp_server_script("normal", &marker.path_str(), &log.path_str());

    let mut runtime =
        AcpSessionRuntime::connect(mock_python_command(&script), fast_config()).expect("connect");
    let created = runtime
        .session_new(&SessionNewRequest::new("/tmp/ws-pre"))
        .expect("session/new");
    let prompt = PromptRequest::text(&created.session_id, "never sent").expect("prompt");

    let (guard, trigger) = ManualInterruptGuard::pair().expect("manual guard");
    trigger.trigger();

    let err = prompt_with_manual_cancel(&mut runtime, &prompt, &guard, CancelConfig::default())
        .expect_err("must abort before prompt");
    assert!(matches!(err, AcpCancelError::AbortedBeforePrompt { .. }));

    let status = runtime.shutdown().expect("shutdown");
    assert!(status.success());

    let logged: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&log.0).expect("log")).expect("json");
    let methods: Vec<_> = logged
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|e| e["method"].as_str())
        .collect();
    assert!(!methods.contains(&"session/prompt"));
    assert!(!methods.contains(&"session/cancel"));
}

#[test]
fn sigint_guard_fails_closed_on_concurrent_install() {
    let _lock = SIGNAL_LOCK.lock().unwrap();
    let g1 = SigintGuard::install().expect("first guard");
    assert!(matches!(
        SigintGuard::install(),
        Err(AcpCancelError::GuardAlreadyActive)
    ));
    drop(g1);
    let _g2 = SigintGuard::install().expect("reinstall succeeds after drop");
}
