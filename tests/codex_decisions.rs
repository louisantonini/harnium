#[path = "."]
mod interfaces {
    #[allow(dead_code)]
    #[path = "../src/harnesses/codex/interfaces/app_server.rs"]
    pub mod app_server;
}

#[path = "."]
mod capabilities {
    #[path = "."]
    pub mod decisions {
        #[allow(dead_code)]
        #[path = "../src/harnesses/codex/capabilities/decisions/rpc.rs"]
        pub mod rpc;
    }
}

use capabilities::decisions::rpc::{
    ApprovalRequest, ApprovalSession, AvailableCommandDecision, COMMAND_EXECUTION_APPROVAL_METHOD,
    CommandExecutionApprovalKind, DecisionError, FILE_CHANGE_APPROVAL_METHOD, OneTimeDecision,
    PendingApprovals, SERVER_REQUEST_RESOLVED_METHOD, SessionEvent, build_reply,
    parse_server_request_frame, parse_server_request_resolved, parse_server_request_value,
};
use interfaces::app_server::{
    Config, Notification, RequestId, TARGET_CODEX_REVISION, codex_stdio_command,
};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-{prefix}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mock_python_command(script: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-u", "-c", script]);
    cmd
}

#[test]
fn parses_command_approval_request_with_integer_id_and_builds_exact_one_time_replies() {
    let raw = json!({
        "id": 42,
        "method": COMMAND_EXECUTION_APPROVAL_METHOD,
        "params": {
            "kind": "command",
            "threadId": "thr_123",
            "turnId": "turn_456",
            "itemId": "item_789",
            "startedAtMs": 1734638224000i64,
            "approvalId": "appr_uuid_1",
            "environmentId": null,
            "reason": "Command is not in trusted list",
            "command": "/bin/sh -c 'echo hello'",
            "cwd": "/tmp/project",
            "proposedExecpolicyAmendment": ["echo"],
            "proposedNetworkPolicyAmendments": [{"action": "allow", "host": "example.com"}],
            "availableDecisions": [
                "accept",
                "acceptForSession",
                {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["echo"]}},
                "decline",
                "cancel"
            ]
        }
    })
    .to_string();

    let parsed = parse_server_request_frame(&raw).expect("parse command approval");
    assert_eq!(parsed.request_id(), &RequestId::Integer(42));
    assert_eq!(parsed.method(), COMMAND_EXECUTION_APPROVAL_METHOD);
    assert_eq!(parsed.kind_label(), "command_execution");
    assert_eq!(parsed.thread_id(), "thr_123");
    assert_eq!(parsed.turn_id(), "turn_456");
    assert_eq!(parsed.item_id(), "item_789");

    let ApprovalRequest::CommandExecution(cmd) = &parsed else {
        panic!("expected CommandExecution variant");
    };
    assert_eq!(cmd.kind, CommandExecutionApprovalKind::Command);
    assert_eq!(cmd.started_at_ms, 1734638224000);
    assert_eq!(cmd.approval_id.as_deref(), Some("appr_uuid_1"));
    assert_eq!(cmd.command.as_deref(), Some("/bin/sh -c 'echo hello'"));
    assert_eq!(cmd.cwd.as_deref(), Some("/tmp/project"));
    assert!(cmd.has_proposed_execpolicy_amendment);
    assert!(cmd.has_proposed_network_policy_amendments);
    assert_eq!(
        cmd.available_decisions.as_deref(),
        Some(
            [
                AvailableCommandDecision::Accept,
                AvailableCommandDecision::AcceptForSession,
                AvailableCommandDecision::AcceptWithExecpolicyAmendment,
                AvailableCommandDecision::Decline,
                AvailableCommandDecision::Cancel,
            ]
            .as_slice()
        )
    );

    let allow = build_reply(&parsed, &RequestId::Integer(42), OneTimeDecision::Allow)
        .expect("build allow reply");
    assert_eq!(
        allow.to_wire_json(),
        json!({"id": 42, "result": {"decision": "accept"}})
    );
    assert!(allow.to_wire_json().get("jsonrpc").is_none());

    let deny = build_reply(&parsed, &RequestId::Integer(42), OneTimeDecision::Deny)
        .expect("build deny reply");
    assert_eq!(
        deny.to_wire_json(),
        json!({"id": 42, "result": {"decision": "decline"}})
    );
}

#[test]
fn parses_command_approval_default_kind_and_string_id_and_enforces_available_decisions() {
    let val = json!({
        "id": "req-cmd-1",
        "method": COMMAND_EXECUTION_APPROVAL_METHOD,
        "params": {
            "threadId": "thr_1",
            "turnId": "turn_1",
            "itemId": "item_1",
            "startedAtMs": 1000,
            "availableDecisions": ["decline"]
        }
    });
    let parsed = parse_server_request_value(&val).expect("parse command approval");
    let ApprovalRequest::CommandExecution(cmd) = &parsed else {
        panic!("expected CommandExecution");
    };
    assert_eq!(cmd.kind, CommandExecutionApprovalKind::Command);
    assert_eq!(cmd.request_id, RequestId::String("req-cmd-1".into()));

    let err = build_reply(
        &parsed,
        &RequestId::String("req-cmd-1".into()),
        OneTimeDecision::Allow,
    )
    .expect_err("allow must be rejected when omitted from availableDecisions");
    assert!(matches!(
        err,
        DecisionError::DecisionNotAvailable {
            decision: OneTimeDecision::Allow,
            ..
        }
    ));

    let deny = build_reply(
        &parsed,
        &RequestId::String("req-cmd-1".into()),
        OneTimeDecision::Deny,
    )
    .expect("decline is available");
    assert_eq!(
        deny.to_wire_json(),
        json!({"id": "req-cmd-1", "result": {"decision": "decline"}})
    );
}

#[test]
fn parses_file_change_approval_request_and_enforces_exact_request_id() {
    let val = json!({
        "id": "patch-req-9",
        "method": FILE_CHANGE_APPROVAL_METHOD,
        "params": {
            "threadId": "thr_file",
            "turnId": "turn_file",
            "itemId": "item_patch_1",
            "startedAtMs": 1734638225000i64,
            "reason": "Write outside workspace",
            "grantRoot": "/tmp/workspace"
        }
    });
    let parsed = parse_server_request_value(&val).expect("parse file change approval");
    assert_eq!(parsed.method(), FILE_CHANGE_APPROVAL_METHOD);
    assert_eq!(parsed.kind_label(), "file_change");
    let ApprovalRequest::FileChange(fc) = &parsed else {
        panic!("expected FileChange");
    };
    assert_eq!(fc.reason.as_deref(), Some("Write outside workspace"));
    assert_eq!(fc.grant_root.as_deref(), Some("/tmp/workspace"));

    // Integer vs string ID mismatch must fail.
    let mismatch = build_reply(&parsed, &RequestId::Integer(9), OneTimeDecision::Allow)
        .expect_err("type-mismatched id must fail");
    assert!(matches!(mismatch, DecisionError::RequestIdMismatch { .. }));

    // Different string ID must fail.
    let mismatch = build_reply(
        &parsed,
        &RequestId::String("patch-req-10".into()),
        OneTimeDecision::Deny,
    )
    .expect_err("wrong string id must fail");
    assert!(matches!(mismatch, DecisionError::RequestIdMismatch { .. }));

    let ok = build_reply(
        &parsed,
        &RequestId::String("patch-req-9".into()),
        OneTimeDecision::Allow,
    )
    .expect("exact string id succeeds");
    assert_eq!(
        ok.to_wire_json(),
        json!({"id": "patch-req-9", "result": {"decision": "accept"}})
    );
}

#[test]
fn rejects_non_approval_server_requests_and_malformed_frames() {
    for unsupported_method in [
        "item/permissions/requestApproval",
        "item/tool/requestUserInput",
        "item/tool/call",
        "mcpServer/elicitation/request",
        "account/chatgptAuthTokens/refresh",
        "attestation/generate",
        "execCommandApproval",
        "applyPatchApproval",
        "unknown/method",
    ] {
        let frame = json!({
            "id": 7,
            "method": unsupported_method,
            "params": {
                "threadId": "thr_1",
                "turnId": "turn_1",
                "itemId": "item_1",
                "startedAtMs": 1
            }
        });
        let err = parse_server_request_value(&frame).expect_err("must reject unsupported request");
        assert!(
            matches!(
                err,
                DecisionError::UnsupportedServerRequest {
                    id: RequestId::Integer(7),
                    ref method
                } if method == unsupported_method
            ),
            "unexpected error for {unsupported_method}: {err:?}"
        );
    }

    let bad_frames = [
        json!({"method": COMMAND_EXECUTION_APPROVAL_METHOD, "params": {}}),
        json!({"id": null, "method": COMMAND_EXECUTION_APPROVAL_METHOD, "params": {}}),
        json!({"id": "", "method": COMMAND_EXECUTION_APPROVAL_METHOD, "params": {}}),
        json!({"id": true, "method": COMMAND_EXECUTION_APPROVAL_METHOD, "params": {}}),
        json!({"id": 1, "method": COMMAND_EXECUTION_APPROVAL_METHOD}),
        json!({
            "id": 1,
            "method": COMMAND_EXECUTION_APPROVAL_METHOD,
            "params": {"threadId": "", "turnId": "t", "itemId": "i", "startedAtMs": 1}
        }),
        json!({
            "id": 1,
            "method": COMMAND_EXECUTION_APPROVAL_METHOD,
            "params": {"kind": "bogus", "threadId": "th", "turnId": "t", "itemId": "i", "startedAtMs": 1}
        }),
        json!({
            "id": 1,
            "method": FILE_CHANGE_APPROVAL_METHOD,
            "params": {"threadId": "th", "turnId": "t", "itemId": "i"}
        }),
    ];
    for frame in bad_frames {
        let err = parse_server_request_value(&frame).expect_err("must reject malformed frame");
        assert!(
            matches!(err, DecisionError::InvalidRequest(_)),
            "expected InvalidRequest for {frame}, got {err:?}"
        );
    }
}

#[test]
fn pending_approvals_enforces_exact_id_single_use_and_resolved_tracking() {
    let mut tracker = PendingApprovals::new();

    let cmd_req = parse_server_request_value(&json!({
        "id": 1,
        "method": COMMAND_EXECUTION_APPROVAL_METHOD,
        "params": {"threadId": "thr", "turnId": "turn", "itemId": "item_1", "startedAtMs": 10}
    }))
    .unwrap();
    let file_req = parse_server_request_value(&json!({
        "id": "1",
        "method": FILE_CHANGE_APPROVAL_METHOD,
        "params": {"threadId": "thr", "turnId": "turn", "itemId": "item_2", "startedAtMs": 11}
    }))
    .unwrap();

    // Integer(1) and String("1") are distinct exact IDs.
    tracker.register(cmd_req.clone()).unwrap();
    tracker.register(file_req).unwrap();
    assert_eq!(tracker.len(), 2);

    // Duplicate registration rejected.
    assert!(matches!(
        tracker.register(cmd_req),
        Err(DecisionError::DuplicateRequestId(RequestId::Integer(1)))
    ));

    // Unknown ID rejected.
    assert!(matches!(
        tracker.reply(&RequestId::Integer(999), OneTimeDecision::Allow),
        Err(DecisionError::UnknownRequestId(RequestId::Integer(999)))
    ));

    // Exact-ID reply succeeds once and cannot be replayed.
    let reply = tracker
        .reply(&RequestId::Integer(1), OneTimeDecision::Allow)
        .unwrap();
    assert_eq!(reply.request_id, RequestId::Integer(1));
    assert_eq!(reply.decision, OneTimeDecision::Allow);
    assert!(matches!(
        tracker.reply(&RequestId::Integer(1), OneTimeDecision::Deny),
        Err(DecisionError::AlreadyResolved(RequestId::Integer(1)))
    ));

    // serverRequest/resolved clears String("1") and prevents late replies.
    let resolved_notif = Notification {
        method: SERVER_REQUEST_RESOLVED_METHOD.to_string(),
        params: Some(json!({"threadId": "thr", "requestId": "1"})),
    };
    let resolved = parse_server_request_resolved(&resolved_notif)
        .unwrap()
        .expect("resolved notification");
    assert!(tracker.mark_resolved(&resolved));
    assert!(tracker.is_empty());
    assert!(matches!(
        tracker.reply(&RequestId::String("1".into()), OneTimeDecision::Allow),
        Err(DecisionError::AlreadyResolved(RequestId::String(ref s))) if s == "1"
    ));
}

#[test]
fn mock_stdio_session_handles_command_and_file_approvals_and_rejects_unsupported_requests() {
    let dir = TempDir::new("decisions-mock-stdio");
    let record_path = dir.path().join("replies.jsonl");
    let script = format!(
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "id": init["id"],
    "result": {{
        "userAgent": "codex-mock/0.179.0",
        "codexHome": "/tmp/mock",
        "platformFamily": "unix",
        "platformOs": "macos",
    }},
}})
_ = sys.stdin.readline()  # initialized

# 1. Command approval (integer ID)
send({{
    "id": 101,
    "method": "item/commandExecution/requestApproval",
    "params": {{
        "kind": "command",
        "threadId": "thr_mock",
        "turnId": "turn_mock",
        "itemId": "item_cmd",
        "startedAtMs": 1734638224000,
        "command": "echo hi",
        "cwd": "/tmp/mock",
        "availableDecisions": ["accept", "acceptForSession", "decline", "cancel"],
    }},
}})
r1 = json.loads(sys.stdin.readline())

# 2. Unsupported permissions approval -> client must fail closed with -32601
send({{
    "id": 102,
    "method": "item/permissions/requestApproval",
    "params": {{
        "threadId": "thr_mock",
        "turnId": "turn_mock",
        "itemId": "item_perm",
        "permissions": {{}},
    }},
}})
r2 = json.loads(sys.stdin.readline())

# 3. File change approval (string ID)
send({{
    "id": "patch-103",
    "method": "item/fileChange/requestApproval",
    "params": {{
        "threadId": "thr_mock",
        "turnId": "turn_mock",
        "itemId": "item_patch",
        "startedAtMs": 1734638224100,
        "reason": "Create demo file",
    }},
}})
r3 = json.loads(sys.stdin.readline())
send({{"method": "serverRequest/resolved", "params": {{"threadId": "thr_mock", "requestId": "patch-103"}}}})

with open({record:?}, "w") as f:
    for item in (r1, r2, r3):
        f.write(json.dumps(item) + "\n")
"#,
        record = record_path.to_str().unwrap()
    );

    let mut session =
        ApprovalSession::connect(mock_python_command(&script), Config::default())
            .expect("connect mock stdio server");

    // 1. Command approval -> allow once
    let ev1 = session
        .next_event(Duration::from_secs(5))
        .expect("command approval event");
    let SessionEvent::Approval(req) = ev1 else {
        panic!("expected command approval, got {ev1:?}");
    };
    let ApprovalRequest::CommandExecution(cmd) = *req else {
        panic!("expected command approval");
    };
    assert_eq!(cmd.request_id, RequestId::Integer(101));
    assert!(
        session
            .reply(&RequestId::String("101".into()), OneTimeDecision::Allow)
            .is_err(),
        "wrong ID type must be rejected"
    );
    let reply1 = session
        .reply(&RequestId::Integer(101), OneTimeDecision::Allow)
        .expect("reply allow");
    assert_eq!(reply1.decision, OneTimeDecision::Allow);

    // 2. Unsupported server request -> rejected automatically fail-closed
    let ev2 = session
        .next_event(Duration::from_secs(5))
        .expect("rejected server request event");
    assert!(matches!(
        ev2,
        SessionEvent::RejectedServerRequest {
            id: RequestId::Integer(102),
            ref method
        } if method == "item/permissions/requestApproval"
    ));

    // 3. File change approval -> deny once
    let ev3 = session
        .next_event(Duration::from_secs(5))
        .expect("file change approval event");
    let SessionEvent::Approval(req) = ev3 else {
        panic!("expected file change approval, got {ev3:?}");
    };
    let ApprovalRequest::FileChange(fc) = *req else {
        panic!("expected file change approval");
    };
    assert_eq!(fc.request_id, RequestId::String("patch-103".into()));
    let reply3 = session
        .reply(&RequestId::String("patch-103".into()), OneTimeDecision::Deny)
        .expect("reply deny");
    assert_eq!(reply3.decision, OneTimeDecision::Deny);

    // 4. Resolved notification
    let ev4 = session
        .next_event(Duration::from_secs(5))
        .expect("resolved notification");
    assert!(matches!(
        ev4,
        SessionEvent::Notification(ref n) if n.method == SERVER_REQUEST_RESOLVED_METHOD
    ));

    let status = session.shutdown().expect("clean shutdown");
    assert!(status.success());

    let lines: Vec<Value> = fs::read_to_string(&record_path)
        .expect("read recorded replies")
        .lines()
        .map(|l| serde_json::from_str(l).expect("parse recorded json"))
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], json!({"id": 101, "result": {"decision": "accept"}}));
    assert_eq!(lines[1]["id"], json!(102));
    assert_eq!(lines[1]["error"]["code"], json!(-32601));
    assert_eq!(
        lines[2],
        json!({"id": "patch-103", "result": {"decision": "decline"}})
    );
}

// ---------------------------------------------------------------------------
// Isolated real Codex 0.179.0 provider verification via local mock Responses HTTP
// ---------------------------------------------------------------------------

struct LocalSseServer {
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    unexpected_paths: Arc<Mutex<Vec<String>>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl LocalSseServer {
    fn start(responses: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local mock HTTP server");
        listener
            .set_nonblocking(true)
            .expect("set listener nonblocking");
        let addr = listener.local_addr().expect("listener addr");
        let stop = Arc::new(AtomicBool::new(false));
        let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
        let unexpected_paths = Arc::new(Mutex::new(Vec::new()));

        let stop_bg = Arc::clone(&stop);
        let unexpected_bg = Arc::clone(&unexpected_paths);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let queue_req = Arc::clone(&queue);
                        let unexpected_req = Arc::clone(&unexpected_bg);
                        thread::spawn(move || {
                            handle_http_request(stream, queue_req, unexpected_req);
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            stop,
            unexpected_paths,
            thread: Some(handle),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    fn chatgpt_base_url(&self) -> String {
        format!("http://{}/backend-api", self.addr)
    }

    fn unexpected_paths(&self) -> Vec<String> {
        self.unexpected_paths.lock().unwrap().clone()
    }
}

impl Drop for LocalSseServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn handle_http_request(
    mut stream: std::net::TcpStream,
    queue: Arc<Mutex<VecDeque<String>>>,
    unexpected_paths: Arc<Mutex<Vec<String>>>,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .to_string();

    let mut content_length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            break;
        }
        if header == "\r\n" || header == "\n" {
            break;
        }
        if let Some((k, v)) = header.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = v.trim().parse::<usize>().unwrap_or(0);
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }

    if path != "/v1/responses" {
        unexpected_paths.lock().unwrap().push(path);
        let _ = stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        );
        return;
    }

    let Some(sse_body) = queue.lock().unwrap().pop_front() else {
        let _ = stream.write_all(
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        );
        return;
    };

    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        sse_body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(sse_body.as_bytes());
    let _ = stream.flush();
}

fn sse_events(events: &[Value]) -> String {
    let mut out = String::new();
    for ev in events {
        out.push_str("data: ");
        out.push_str(&ev.to_string());
        out.push_str("\n\n");
    }
    out
}

fn sse_exec_command(resp_id: &str, call_id: &str, cmd: &str, workdir: &Path) -> String {
    let args = json!({
        "cmd": cmd,
        "workdir": workdir.to_string_lossy(),
        "yield_time_ms": 5000,
    })
    .to_string();
    sse_events(&[
        json!({"type": "response.created", "response": {"id": resp_id}}),
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "name": "exec_command",
                "arguments": args,
            }
        }),
        json!({"type": "response.completed", "response": {"id": resp_id, "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}}),
    ])
}

fn sse_apply_patch(resp_id: &str, call_id: &str, patch: &str, workdir: &Path) -> String {
    let cmd = format!("apply_patch <<'EOF'\n{patch}\nEOF");
    sse_exec_command(resp_id, call_id, &cmd, workdir)
}

fn sse_final_message(resp_id: &str, item_id: &str, text: &str) -> String {
    sse_events(&[
        json!({"type": "response.created", "response": {"id": resp_id}}),
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "message",
                "id": item_id,
                "role": "assistant",
                "content": [{"type": "output_text", "text": text}],
            }
        }),
        json!({"type": "response.completed", "response": {"id": resp_id, "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}}),
    ])
}

fn locate_codex_binary() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("codex");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn run_turn_with_single_approval(
    session: &mut ApprovalSession,
    thread_id: &str,
    prompt: &str,
    cwd: &Path,
    expected_kind: &str,
    decision: OneTimeDecision,
) -> ApprovalRequest {
    let turn_resp = session
        .request_raw(
            "turn/start",
            Some(json!({
                "threadId": thread_id,
                "cwd": cwd.to_string_lossy(),
                "approvalPolicy": "untrusted",
                "input": [{"type": "text", "text": prompt, "text_elements": []}],
            })),
        )
        .expect("turn/start");
    let turn_id = turn_resp["turn"]["id"]
        .as_str()
        .expect("turn.id")
        .to_owned();

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut captured_approval: Option<ApprovalRequest> = None;
    let mut saw_resolved = false;

    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .expect("timed out waiting for approval and turn/completed");
        match session.next_event(remaining).expect("read session event") {
            SessionEvent::Approval(req) => {
                assert!(
                    captured_approval.is_none(),
                    "expected a single approval request for this turn, got second: {req:?}"
                );
                assert_eq!(req.kind_label(), expected_kind);
                assert_eq!(req.thread_id(), thread_id);
                assert_eq!(req.turn_id(), turn_id);

                // Wrong exact ID must be rejected locally before replying with the real ID.
                let bogus_id = RequestId::String("wrong-approval-id".into());
                assert!(matches!(
                    session.reply(&bogus_id, decision),
                    Err(DecisionError::UnknownRequestId(_))
                ));

                let reply = session
                    .reply(req.request_id(), decision)
                    .expect("send exact-ID one-time decision");
                assert_eq!(reply.request_id, *req.request_id());
                assert_eq!(reply.decision, decision);

                // Duplicate reply to the same ID must be rejected.
                assert!(matches!(
                    session.reply(req.request_id(), OneTimeDecision::Deny),
                    Err(DecisionError::AlreadyResolved(_))
                ));

                captured_approval = Some(*req);
            }
            SessionEvent::Notification(notif) => {
                if let Some(resolved) = parse_server_request_resolved(&notif).expect("parse resolved")
                    && captured_approval
                        .as_ref()
                        .is_some_and(|a| a.request_id() == &resolved.request_id)
                {
                    saw_resolved = true;
                }
                if notif.method == "turn/completed"
                    && notif
                        .params
                        .as_ref()
                        .and_then(|p| p.pointer("/turn/id"))
                        .and_then(Value::as_str)
                        == Some(turn_id.as_str())
                {
                    break;
                }
            }
            SessionEvent::RejectedServerRequest { id, method } => {
                panic!("unexpected unsupported server request `{method}` (id {id})");
            }
        }
    }

    let approval = captured_approval.expect("provider must emit approval request");
    assert!(
        saw_resolved,
        "provider must emit serverRequest/resolved for exact request id {}",
        approval.request_id()
    );
    approval
}

#[test]
#[ignore = "requires installed Codex 0.179.0"]
fn real_isolated_codex_app_server_command_and_file_approvals_one_time_allow_and_deny() {
    let codex_bin = locate_codex_binary().expect("codex binary must be on PATH");
    let codex_dir = codex_bin
        .parent()
        .expect("codex parent dir")
        .to_str()
        .expect("UTF-8 codex dir");
    let sanitized_path = format!("{codex_dir}:/usr/bin:/bin");

    let version_out = Command::new(&codex_bin)
        .env_clear()
        .env("PATH", &sanitized_path)
        .arg("--version")
        .output()
        .expect("run codex --version");
    assert!(version_out.status.success(), "codex --version failed");
    let version = String::from_utf8(version_out.stdout).expect("UTF-8 version");
    assert!(
        version.trim().ends_with(TARGET_CODEX_REVISION),
        "expected codex {TARGET_CODEX_REVISION}, got `{}`",
        version.trim()
    );

    let sandbox = TempDir::new("codex-decisions-real");
    let home_dir = sandbox.path().join("home");
    let codex_home = sandbox.path().join("codex-home");
    let project_dir = sandbox.path().join("project");
    let tmp_dir = sandbox.path().join("tmp");
    let xdg_config = sandbox.path().join("xdg/config");
    let xdg_cache = sandbox.path().join("xdg/cache");
    let xdg_data = sandbox.path().join("xdg/data");
    let xdg_state = sandbox.path().join("xdg/state");
    for d in [
        &home_dir,
        &codex_home,
        &project_dir,
        &tmp_dir,
        &xdg_config,
        &xdg_cache,
        &xdg_data,
        &xdg_state,
    ] {
        fs::create_dir_all(d).expect("create sandbox subdir");
    }

    let allowed_cmd_file = project_dir.join("allowed_cmd.txt");
    let denied_cmd_file = project_dir.join("denied_cmd.txt");
    let allowed_patch_file = project_dir.join("allowed_patch.txt");
    let denied_patch_file = project_dir.join("denied_patch.txt");

    let server = LocalSseServer::start(vec![
        // Turn 1: command execution (one-time allow)
        sse_exec_command(
            "resp_cmd_allow_1",
            "call_cmd_allow",
            &format!("printf ALLOWED_ONCE > {}", allowed_cmd_file.display()),
            &project_dir,
        ),
        sse_final_message("resp_cmd_allow_2", "msg_cmd_allow", "command allowed"),
        // Turn 2: command execution (one-time deny — also proves Turn 1 was one-time only)
        sse_exec_command(
            "resp_cmd_deny_1",
            "call_cmd_deny",
            &format!("printf DENIED_ONCE > {}", denied_cmd_file.display()),
            &project_dir,
        ),
        sse_final_message("resp_cmd_deny_2", "msg_cmd_deny", "command denied"),
        // Turn 3: file change patch (one-time allow)
        sse_apply_patch(
            "resp_patch_allow_1",
            "call_patch_allow",
            "*** Begin Patch\n*** Add File: allowed_patch.txt\n+patched once\n*** End Patch",
            &project_dir,
        ),
        sse_final_message("resp_patch_allow_2", "msg_patch_allow", "patch allowed"),
        // Turn 4: file change patch (one-time deny — also proves Turn 3 was one-time only)
        sse_apply_patch(
            "resp_patch_deny_1",
            "call_patch_deny",
            "*** Begin Patch\n*** Add File: denied_patch.txt\n+must not exist\n*** End Patch",
            &project_dir,
        ),
        sse_final_message("resp_patch_deny_2", "msg_patch_deny", "patch denied"),
    ]);

    let config_toml = format!(
        r#"
model = "gpt-5.4"
model_provider = "local"
check_for_update_on_startup = false
cli_auth_credentials_store = "ephemeral"
mcp_oauth_credentials_store = "file"
chatgpt_base_url = "{chatgpt_url}"

[features]
plugins = false

[analytics]
enabled = false

[feedback]
enabled = false

[otel]
exporter = "none"
trace_exporter = "none"
metrics_exporter = "none"

[model_providers.local]
name = "Local Fake Responses"
base_url = "{base_url}"
wire_api = "responses"
requires_openai_auth = false
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0
"#,
        chatgpt_url = server.chatgpt_base_url(),
        base_url = server.base_url(),
    );
    fs::write(codex_home.join("config.toml"), config_toml).expect("write isolated config.toml");

    let mut cmd = codex_stdio_command(&codex_bin);
    cmd.env_clear()
        .env("PATH", &sanitized_path)
        .env("HOME", &home_dir)
        .env("CODEX_HOME", &codex_home)
        .env("CODEX_SQLITE_HOME", &codex_home)
        .env("TMPDIR", &tmp_dir)
        .env("XDG_CONFIG_HOME", &xdg_config)
        .env("XDG_CACHE_HOME", &xdg_cache)
        .env("XDG_DATA_HOME", &xdg_data)
        .env("XDG_STATE_HOME", &xdg_state)
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("ALL_PROXY", "http://127.0.0.1:1")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("http_proxy", "http://127.0.0.1:1")
        .env("https_proxy", "http://127.0.0.1:1")
        .env("all_proxy", "http://127.0.0.1:1")
        .env("no_proxy", "127.0.0.1,localhost")
        .env("TOKIO_WORKER_THREADS", "2")
        .current_dir(&project_dir);

    let config = Config {
        timeout: Duration::from_secs(10),
        shutdown_timeout: Duration::from_secs(5),
        ..Config::default()
    };

    let mut session = ApprovalSession::connect(cmd, config).expect("connect isolated codex");
    assert_eq!(
        fs::canonicalize(&session.initialize_response().codex_home).expect("canonicalize returned"),
        fs::canonicalize(&codex_home).expect("canonicalize expected"),
        "app-server must use isolated CODEX_HOME"
    );

    let started_thread = session
        .request_raw(
            "thread/start",
            Some(json!({
                "model": "gpt-5.4",
                "cwd": project_dir.to_string_lossy(),
                "approvalPolicy": "untrusted",
                "sandbox": "workspace-write",
            })),
        )
        .expect("thread/start");
    let thread_id = started_thread["thread"]["id"]
        .as_str()
        .expect("thread.id")
        .to_owned();

    // 1. Command execution: one-time allow -> file created.
    let cmd_allow_req = run_turn_with_single_approval(
        &mut session,
        &thread_id,
        "run allowed command",
        &project_dir,
        "command_execution",
        OneTimeDecision::Allow,
    );
    assert!(matches!(cmd_allow_req, ApprovalRequest::CommandExecution(_)));
    assert_eq!(
        fs::read_to_string(&allowed_cmd_file).expect("allowed command must create file"),
        "ALLOWED_ONCE"
    );

    // 2. Command execution: one-time deny -> file NOT created.
    let cmd_deny_req = run_turn_with_single_approval(
        &mut session,
        &thread_id,
        "run denied command",
        &project_dir,
        "command_execution",
        OneTimeDecision::Deny,
    );
    assert!(matches!(cmd_deny_req, ApprovalRequest::CommandExecution(_)));
    assert!(
        !denied_cmd_file.exists(),
        "denied command must not create file"
    );

    // 3. File change: one-time allow -> patched file created.
    let patch_allow_req = run_turn_with_single_approval(
        &mut session,
        &thread_id,
        "apply allowed patch",
        &project_dir,
        "file_change",
        OneTimeDecision::Allow,
    );
    assert!(matches!(patch_allow_req, ApprovalRequest::FileChange(_)));
    assert_eq!(
        fs::read_to_string(&allowed_patch_file).expect("allowed patch must create file"),
        "patched once\n"
    );

    // 4. File change: one-time deny -> patched file NOT created.
    let patch_deny_req = run_turn_with_single_approval(
        &mut session,
        &thread_id,
        "apply denied patch",
        &project_dir,
        "file_change",
        OneTimeDecision::Deny,
    );
    assert!(matches!(patch_deny_req, ApprovalRequest::FileChange(_)));
    assert!(
        !denied_patch_file.exists(),
        "denied patch must not create file"
    );

    let status = session.shutdown().expect("clean shutdown");
    assert!(status.success(), "expected clean exit, got {status}");
    assert!(
        server.unexpected_paths().is_empty(),
        "unexpected local HTTP requests: {:?}",
        server.unexpected_paths()
    );
    assert!(
        !codex_home.join("auth.json").exists(),
        "isolated mock run must not create auth.json"
    );
}
