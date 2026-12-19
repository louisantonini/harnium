//! Synthetic local-mock integration tests for `acp_permission_client`:
//! connecting `interfaces::acp` (`AcpClient`) with `capabilities::acp_permission`
//! (`PermissionRequest`, `PermissionDecision`, `PermissionTracker`, once-only validation).
//!
//! Verification scope: synthetic local Python stdio mock subprocesses only. Never invokes `agy` or
//! `antigravity`, never accesses user sessions or external networks, never performs automatic
//! permission grants, and makes no live TUI synchrony claim.

#[path = "../src/harnesses/antigravity/interfaces"]
mod interfaces {
    #[allow(dead_code)]
    pub mod acp;
}

#[path = "../src/harnesses/antigravity/capabilities"]
mod capabilities {
    #[allow(dead_code)]
    pub mod acp_permission;
    #[allow(dead_code)]
    pub mod acp_turn;
}

#[allow(dead_code)]
#[path = "../src/harnesses/antigravity/acp_permission_client.rs"]
mod acp_permission_client;

use acp_permission_client::{
    ExplicitPermissionDecision, PermissionClientError, PermissionHandlingPolicy,
    VERIFICATION_SCOPE, prompt_with_permission_policy, request_with_permission_policy,
};
use capabilities::acp_permission::{
    PermissionDecision, PermissionError, PermissionOptionKind, PermissionOutcome,
    RequestId as PermissionRequestId, StaleReason,
};
use capabilities::acp_turn::PromptRequest;
use interfaces::acp::{AcpClient, Config, Error as RpcError, RequestId as RpcRequestId};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

fn fast_config() -> Config {
    Config {
        timeout: Duration::from_secs(20),
        shutdown_timeout: Duration::from_secs(5),
        ..Config::default()
    }
}

fn read_recorded_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("read recorded wire frame"))
        .expect("parse recorded JSON")
}

#[test]
fn default_fail_closed_refuses_permission_request_without_automatic_grant() {
    assert!(VERIFICATION_SCOPE.contains("synthetic"));
    assert!(VERIFICATION_SCOPE.contains("no live Antigravity CLI"));
    assert!(VERIFICATION_SCOPE.contains("no automatic grants"));
    assert!(VERIFICATION_SCOPE.contains("no TUI synchrony"));
    assert_eq!(
        PermissionHandlingPolicy::default(),
        PermissionHandlingPolicy::FailClosed
    );

    let dir = TempDir::new("ag-perm-default-refuse");
    let record_path = dir.path().join("reply.json");
    let script = format!(
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})

_prompt = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": 91,
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-1",
        "toolCall": {{"toolCallId": "tc-1", "title": "run command"}},
        "options": [
            {{"optionId": "allow-1", "name": "Allow once", "kind": "allow_once"}},
            {{"optionId": "reject-1", "name": "Reject once", "kind": "reject_once"}},
        ],
    }},
}})

reply = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump(reply, f)
"#,
        record = record_path.to_str().unwrap()
    );

    let mut client =
        AcpClient::connect(mock_python_command(&script), fast_config()).expect("connect mock");
    let prompt = PromptRequest::text("sess-1", "hello").expect("valid prompt");
    let err = prompt_with_permission_policy(&mut client, &prompt, PermissionHandlingPolicy::default())
        .expect_err("default policy must fail closed");

    match err {
        PermissionClientError::Transport(RpcError::ClientRequestRefused { id, method, .. }) => {
            assert_eq!(id, RpcRequestId::Integer(91));
            assert_eq!(method, "session/request_permission");
        }
        other => panic!("expected ClientRequestRefused, got {other:?}"),
    }

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success());

    let recorded = read_recorded_json(&record_path);
    assert_eq!(recorded["jsonrpc"], json!("2.0"));
    assert_eq!(recorded["id"], json!(91));
    assert_eq!(recorded["error"]["code"], json!(-32601));
    assert!(recorded.get("result").is_none());
}

#[test]
fn explicit_opt_in_one_shot_allow_once_exact_match_completes_prompt_and_subsequent_rpc_stays_fail_closed()
{
    let dir = TempDir::new("ag-perm-allow-once");
    let record_path = dir.path().join("replies.json");
    let script = format!(
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})

recorded = []

# First prompt: server sends update, permission request id=42, waits for exact response, then completes.
prompt1 = json.loads(sys.stdin.readline())
assert prompt1["method"] == "session/prompt"
assert prompt1["params"]["sessionId"] == "sess-1"
send({{
    "jsonrpc": "2.0",
    "method": "session/update",
    "params": {{
        "sessionId": "sess-1",
        "update": {{
            "sessionUpdate": "agent_message_chunk",
            "content": {{"type": "text", "text": "before "}},
        }},
    }},
}})
send({{
    "jsonrpc": "2.0",
    "id": 42,
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-1",
        "toolCall": {{"toolCallId": "tc-allow-1", "title": "read file"}},
        "options": [
            {{"optionId": "opt-allow-always", "name": "Allow always", "kind": "allow_always"}},
            {{"optionId": "opt-allow-once", "name": "Allow once", "kind": "allow_once"}},
            {{"optionId": "opt-reject-once", "name": "Reject once", "kind": "reject_once"}},
        ],
    }},
}})
perm_reply_1 = json.loads(sys.stdin.readline())
recorded.append(perm_reply_1)
assert perm_reply_1["id"] == 42
assert perm_reply_1["result"]["outcome"] == {{"outcome": "selected", "optionId": "opt-allow-once"}}

send({{
    "jsonrpc": "2.0",
    "method": "session/update",
    "params": {{
        "sessionId": "sess-1",
        "update": {{
            "sessionUpdate": "agent_message_chunk",
            "content": {{"type": "text", "text": "after"}},
        }},
    }},
}})
send({{
    "jsonrpc": "2.0",
    "id": prompt1["id"],
    "result": {{"stopReason": "end_turn"}},
}})

# Second prompt on same client without opt-in: must still fail closed.
prompt2 = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": 43,
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-1",
        "toolCall": {{"toolCallId": "tc-second", "title": "second tool"}},
        "options": [
            {{"optionId": "opt-allow-once", "name": "Allow once", "kind": "allow_once"}},
        ],
    }},
}})
perm_reply_2 = json.loads(sys.stdin.readline())
recorded.append(perm_reply_2)

with open({record:?}, "w") as f:
    json.dump(recorded, f)
"#,
        record = record_path.to_str().unwrap()
    );

    let mut client =
        AcpClient::connect(mock_python_command(&script), fast_config()).expect("connect mock");

    let prompt1 = PromptRequest::text("sess-1", "run tool").expect("valid prompt");
    let decision = ExplicitPermissionDecision::new(42_i64, "sess-1", PermissionDecision::AllowOnce)
        .expect("valid decision")
        .with_tool_call_id("tc-allow-1")
        .expect("valid tool_call_id");

    let outcome = prompt_with_permission_policy(
        &mut client,
        &prompt1,
        PermissionHandlingPolicy::OneShotExact(decision),
    )
    .expect("exact one-shot allow_once should complete prompt");

    assert_eq!(outcome.result["stopReason"], json!("end_turn"));
    let handled = outcome
        .handled_permission
        .expect("matching permission request must be recorded");
    assert_eq!(handled.request.request_id, PermissionRequestId::Integer(42));
    assert_eq!(handled.request.session_id, "sess-1");
    assert_eq!(handled.request.tool_call.tool_call_id, "tc-allow-1");
    assert_eq!(
        handled.response.outcome,
        PermissionOutcome::Selected {
            option_id: "opt-allow-once".to_string(),
            kind: PermissionOptionKind::AllowOnce,
        }
    );

    assert_eq!(outcome.turn.live.agent_text, "before after");
    assert!(client.notifications().is_empty());

    // Second RPC on same client using default AcpClient::request must remain fail-closed.
    let err = client
        .request("session/prompt", Some(prompt1.to_params_json()))
        .expect_err("subsequent plain request must stay fail-closed");
    assert!(matches!(
        err,
        RpcError::ClientRequestRefused {
            id: RpcRequestId::Integer(43),
            ..
        }
    ));

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success());

    let recorded = read_recorded_json(&record_path);
    assert_eq!(recorded[0]["id"], json!(42));
    assert_eq!(
        recorded[0]["result"]["outcome"],
        json!({"outcome": "selected", "optionId": "opt-allow-once"})
    );
    assert_eq!(recorded[1]["id"], json!(43));
    assert_eq!(recorded[1]["error"]["code"], json!(-32601));
}

#[test]
fn explicit_opt_in_supports_string_id_deny_once_select_once_deny_or_cancel_and_cancel() {
    let dir = TempDir::new("ag-perm-decisions");
    let record_path = dir.path().join("replies.json");
    let script = format!(
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})

recorded = []
cases = [
    (
        "perm-deny",
        "tc-1",
        [
            {{"optionId": "a1", "name": "Allow once", "kind": "allow_once"}},
            {{"optionId": "r1", "name": "Reject once", "kind": "reject_once"}},
        ],
    ),
    (
        "perm-select",
        "tc-2",
        [
            {{"optionId": "a-safe", "name": "Allow read", "kind": "allow_once"}},
            {{"optionId": "a-wide", "name": "Allow edit", "kind": "allow_once"}},
        ],
    ),
    (
        "perm-deny-or-cancel",
        "tc-3",
        [
            {{"optionId": "a1", "name": "Allow once", "kind": "allow_once"}},
            {{"optionId": "r-always", "name": "Reject always", "kind": "reject_always"}},
        ],
    ),
    (
        "perm-cancel",
        "tc-4",
        [
            {{"optionId": "a1", "name": "Allow once", "kind": "allow_once"}},
            {{"optionId": "r1", "name": "Reject once", "kind": "reject_once"}},
        ],
    ),
]

for req_id, tc_id, options in cases:
    prompt = json.loads(sys.stdin.readline())
    send({{
        "jsonrpc": "2.0",
        "id": req_id,
        "method": "session/request_permission",
        "params": {{
            "sessionId": "sess-decisions",
            "toolCall": {{"toolCallId": tc_id}},
            "options": options,
        }},
    }})
    reply = json.loads(sys.stdin.readline())
    recorded.append(reply)
    send({{
        "jsonrpc": "2.0",
        "id": prompt["id"],
        "result": {{"stopReason": "end_turn"}},
    }})

with open({record:?}, "w") as f:
    json.dump(recorded, f)
"#,
        record = record_path.to_str().unwrap()
    );

    let mut client =
        AcpClient::connect(mock_python_command(&script), fast_config()).expect("connect mock");
    let prompt = PromptRequest::text("sess-decisions", "check").expect("valid prompt");

    // 1. DenyOnce
    let d1 = ExplicitPermissionDecision::new("perm-deny", "sess-decisions", PermissionDecision::DenyOnce)
        .unwrap()
        .with_tool_call_id("tc-1")
        .unwrap();
    let o1 = prompt_with_permission_policy(&mut client, &prompt, PermissionHandlingPolicy::OneShotExact(d1))
        .expect("DenyOnce succeeds");
    assert_eq!(
        o1.handled_permission.unwrap().response.outcome,
        PermissionOutcome::Selected {
            option_id: "r1".into(),
            kind: PermissionOptionKind::RejectOnce,
        }
    );

    // 2. SelectOnceOption disambiguating two allow_once options
    let d2 = ExplicitPermissionDecision::new(
        "perm-select",
        "sess-decisions",
        PermissionDecision::select_once("a-safe"),
    )
    .unwrap();
    let o2 = prompt_with_permission_policy(&mut client, &prompt, PermissionHandlingPolicy::OneShotExact(d2))
        .expect("SelectOnceOption succeeds");
    assert_eq!(
        o2.handled_permission.unwrap().response.outcome,
        PermissionOutcome::Selected {
            option_id: "a-safe".into(),
            kind: PermissionOptionKind::AllowOnce,
        }
    );

    // 3. DenyOrCancel falls back to Cancelled instead of reject_always
    let d3 = ExplicitPermissionDecision::new(
        "perm-deny-or-cancel",
        "sess-decisions",
        PermissionDecision::DenyOrCancel,
    )
    .unwrap();
    let o3 = prompt_with_permission_policy(&mut client, &prompt, PermissionHandlingPolicy::OneShotExact(d3))
        .expect("DenyOrCancel succeeds with cancelled");
    assert_eq!(
        o3.handled_permission.unwrap().response.outcome,
        PermissionOutcome::Cancelled
    );

    // 4. Explicit Cancel
    let d4 = ExplicitPermissionDecision::new("perm-cancel", "sess-decisions", PermissionDecision::Cancel)
        .unwrap();
    let o4 = prompt_with_permission_policy(&mut client, &prompt, PermissionHandlingPolicy::OneShotExact(d4))
        .expect("Cancel succeeds");
    assert_eq!(
        o4.handled_permission.unwrap().response.outcome,
        PermissionOutcome::Cancelled
    );

    assert!(client.shutdown().expect("clean shutdown").success());

    let recorded = read_recorded_json(&record_path);
    assert_eq!(
        recorded[0]["result"]["outcome"],
        json!({"outcome": "selected", "optionId": "r1"})
    );
    assert_eq!(
        recorded[1]["result"]["outcome"],
        json!({"outcome": "selected", "optionId": "a-safe"})
    );
    assert_eq!(
        recorded[2]["result"]["outcome"],
        json!({"outcome": "cancelled"})
    );
    assert_eq!(
        recorded[3]["result"]["outcome"],
        json!({"outcome": "cancelled"})
    );
}

#[test]
fn rejects_request_id_type_and_value_mismatch_fail_closed() {
    for (server_id_json, expected_actual) in [
        ("\"7\"", PermissionRequestId::String("7".into())),
        ("8", PermissionRequestId::Integer(8)),
    ] {
        let dir = TempDir::new("ag-perm-id-mismatch");
        let record_path = dir.path().join("reply.json");
        let script = format!(
            r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})
_p = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": {server_id},
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-1",
        "toolCall": {{"toolCallId": "tc-1"}},
        "options": [
            {{"optionId": "a1", "name": "Allow once", "kind": "allow_once"}},
        ],
    }},
}})
reply = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump(reply, f)
"#,
            server_id = server_id_json,
            record = record_path.to_str().unwrap()
        );

        let mut client =
            AcpClient::connect(mock_python_command(&script), fast_config()).expect("connect mock");
        let prompt = PromptRequest::text("sess-1", "hi").unwrap();
        let decision = ExplicitPermissionDecision::new(7_i64, "sess-1", PermissionDecision::AllowOnce)
            .unwrap();

        let err = prompt_with_permission_policy(
            &mut client,
            &prompt,
            PermissionHandlingPolicy::OneShotExact(decision),
        )
        .expect_err("mismatched request id must fail closed");

        assert!(matches!(
            err,
            PermissionClientError::Permission(PermissionError::RequestIdMismatch {
                expected: PermissionRequestId::Integer(7),
                actual,
            }) if actual == expected_actual
        ));

        assert!(client.shutdown().expect("clean shutdown").success());

        let recorded = read_recorded_json(&record_path);
        assert_eq!(recorded["error"]["code"], json!(-32601));
        assert!(recorded.get("result").is_none());
    }
}

#[test]
fn rejects_session_id_and_tool_call_id_mismatch_fail_closed() {
    // 1. Upfront session_id mismatch between PromptRequest and ExplicitPermissionDecision
    let idle_script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {
        "protocolVersion": 1,
        "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
        "agentCapabilities": {},
    },
})
# Should receive EOF without any prompt being sent
rest = sys.stdin.read()
assert rest == "", f"unexpected wire traffic: {rest!r}"
"#;
    let mut client =
        AcpClient::connect(mock_python_command(idle_script), fast_config()).expect("connect mock");
    let prompt = PromptRequest::text("sess-a", "hi").unwrap();
    let mismatched_decision =
        ExplicitPermissionDecision::new(1_i64, "sess-b", PermissionDecision::AllowOnce).unwrap();
    let err = prompt_with_permission_policy(
        &mut client,
        &prompt,
        PermissionHandlingPolicy::OneShotExact(mismatched_decision),
    )
    .expect_err("mismatched prompt/decision sessionId must fail before sending");
    assert!(matches!(
        err,
        PermissionClientError::Permission(PermissionError::SessionIdMismatch { .. })
    ));
    assert!(client.shutdown().expect("clean shutdown").success());

    // 2. Wire sessionId mismatch from server
    let dir = TempDir::new("ag-perm-scope-mismatch");
    let record_sess = dir.path().join("sess.json");
    let sess_script = format!(
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})
_p = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": 10,
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-other",
        "toolCall": {{"toolCallId": "tc-1"}},
        "options": [{{"optionId": "a1", "name": "Allow once", "kind": "allow_once"}}],
    }},
}})
reply = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump(reply, f)
"#,
        record = record_sess.to_str().unwrap()
    );
    let mut client =
        AcpClient::connect(mock_python_command(&sess_script), fast_config()).expect("connect mock");
    let prompt = PromptRequest::text("sess-1", "hi").unwrap();
    let decision =
        ExplicitPermissionDecision::new(10_i64, "sess-1", PermissionDecision::AllowOnce).unwrap();
    let err = prompt_with_permission_policy(
        &mut client,
        &prompt,
        PermissionHandlingPolicy::OneShotExact(decision),
    )
    .expect_err("wire sessionId mismatch must fail closed");
    assert!(matches!(
        err,
        PermissionClientError::Permission(PermissionError::SessionIdMismatch { .. })
    ));
    assert!(client.shutdown().expect("clean shutdown").success());
    assert_eq!(
        read_recorded_json(&record_sess)["error"]["code"],
        json!(-32601)
    );

    // 3. Wire toolCallId mismatch from server
    let record_tc = dir.path().join("tc.json");
    let tc_script = format!(
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})
_p = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": 11,
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-1",
        "toolCall": {{"toolCallId": "tc-actual"}},
        "options": [{{"optionId": "a1", "name": "Allow once", "kind": "allow_once"}}],
    }},
}})
reply = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump(reply, f)
"#,
        record = record_tc.to_str().unwrap()
    );
    let mut client =
        AcpClient::connect(mock_python_command(&tc_script), fast_config()).expect("connect mock");
    let decision = ExplicitPermissionDecision::new(11_i64, "sess-1", PermissionDecision::AllowOnce)
        .unwrap()
        .with_tool_call_id("tc-expected")
        .unwrap();
    let err = prompt_with_permission_policy(
        &mut client,
        &prompt,
        PermissionHandlingPolicy::OneShotExact(decision),
    )
    .expect_err("toolCallId mismatch must fail closed");
    assert!(matches!(
        err,
        PermissionClientError::Permission(PermissionError::ToolCallIdMismatch { .. })
    ));
    assert!(client.shutdown().expect("clean shutdown").success());
    assert_eq!(
        read_recorded_json(&record_tc)["error"]["code"],
        json!(-32601)
    );
}

#[test]
fn rejects_persistent_and_ambiguous_options_fail_closed() {
    let cases = [
        (
            "persistent-explicit",
            PermissionDecision::select_once("opt-always"),
            json!([
                {"optionId": "opt-always", "name": "Allow always", "kind": "allow_always"},
                {"optionId": "opt-once", "name": "Allow once", "kind": "allow_once"},
            ]),
            "persistent",
        ),
        (
            "only-persistent-offered",
            PermissionDecision::AllowOnce,
            json!([
                {"optionId": "opt-always", "name": "Allow always", "kind": "allow_always"},
            ]),
            "no_eligible",
        ),
        (
            "ambiguous-allow-once",
            PermissionDecision::AllowOnce,
            json!([
                {"optionId": "opt-a", "name": "Allow once A", "kind": "allow_once"},
                {"optionId": "opt-b", "name": "Allow once B", "kind": "allow_once"},
            ]),
            "ambiguous",
        ),
    ];

    let dir = TempDir::new("ag-perm-policy-reject");
    for (name, decision_kind, options_json, expected_variant) in cases {
        let record_path = dir.path().join(format!("{name}.json"));
        let script = format!(
            r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})
_p = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": 21,
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-1",
        "toolCall": {{"toolCallId": "tc-1"}},
        "options": {options},
    }},
}})
reply = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump(reply, f)
"#,
            options = options_json,
            record = record_path.to_str().unwrap()
        );

        let mut client =
            AcpClient::connect(mock_python_command(&script), fast_config()).expect("connect mock");
        let prompt = PromptRequest::text("sess-1", "hi").unwrap();
        let decision = ExplicitPermissionDecision::new(21_i64, "sess-1", decision_kind).unwrap();
        let err = prompt_with_permission_policy(
            &mut client,
            &prompt,
            PermissionHandlingPolicy::OneShotExact(decision),
        )
        .expect_err("forbidden or ambiguous option must fail closed");

        match (expected_variant, err) {
            (
                "persistent",
                PermissionClientError::Permission(PermissionError::PersistentDecisionRejected {
                    ..
                }),
            )
            | (
                "no_eligible",
                PermissionClientError::Permission(PermissionError::NoEligibleOnceOption { .. }),
            )
            | (
                "ambiguous",
                PermissionClientError::Permission(PermissionError::AmbiguousOnceOption { .. }),
            ) => {}
            (expected, other) => panic!("case `{name}` expected {expected}, got {other:?}"),
        }

        assert!(client.shutdown().expect("clean shutdown").success());
        let recorded = read_recorded_json(&record_path);
        assert_eq!(recorded["error"]["code"], json!(-32601));
        assert!(recorded.get("result").is_none());
    }
}

#[test]
fn one_shot_refuses_second_and_duplicate_permission_requests_in_same_rpc() {
    let dir = TempDir::new("ag-perm-second");

    // Subcase A: Duplicate of the same request ID -> StaleRequest(AlreadyDecided)
    let record_dup = dir.path().join("dup.json");
    let dup_script = format!(
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})
_p = json.loads(sys.stdin.readline())
req = {{
    "jsonrpc": "2.0",
    "id": 50,
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-1",
        "toolCall": {{"toolCallId": "tc-1"}},
        "options": [{{"optionId": "a1", "name": "Allow once", "kind": "allow_once"}}],
    }},
}}
send(req)
r1 = json.loads(sys.stdin.readline())
send(req)
r2 = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump([r1, r2], f)
"#,
        record = record_dup.to_str().unwrap()
    );

    let mut client =
        AcpClient::connect(mock_python_command(&dup_script), fast_config()).expect("connect mock");
    let prompt = PromptRequest::text("sess-1", "hi").unwrap();
    let decision =
        ExplicitPermissionDecision::new(50_i64, "sess-1", PermissionDecision::AllowOnce).unwrap();
    let err = prompt_with_permission_policy(
        &mut client,
        &prompt,
        PermissionHandlingPolicy::OneShotExact(decision),
    )
    .expect_err("duplicate permission request must fail closed");
    assert!(matches!(
        err,
        PermissionClientError::Permission(PermissionError::StaleRequest {
            request_id: PermissionRequestId::Integer(50),
            reason: StaleReason::AlreadyDecided,
        })
    ));
    assert!(client.shutdown().expect("clean shutdown").success());

    let recorded_dup = read_recorded_json(&record_dup);
    assert_eq!(
        recorded_dup[0]["result"]["outcome"],
        json!({"outcome": "selected", "optionId": "a1"})
    );
    assert_eq!(recorded_dup[1]["error"]["code"], json!(-32601));

    // Subcase B: Second distinct request ID -> OneShotAlreadyConsumed
    let record_second = dir.path().join("second.json");
    let second_script = format!(
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})
_p = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": 50,
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-1",
        "toolCall": {{"toolCallId": "tc-1"}},
        "options": [{{"optionId": "a1", "name": "Allow once", "kind": "allow_once"}}],
    }},
}})
r1 = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": 51,
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-1",
        "toolCall": {{"toolCallId": "tc-2"}},
        "options": [{{"optionId": "a1", "name": "Allow once", "kind": "allow_once"}}],
    }},
}})
r2 = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump([r1, r2], f)
"#,
        record = record_second.to_str().unwrap()
    );

    let mut client = AcpClient::connect(mock_python_command(&second_script), fast_config())
        .expect("connect mock");
    let decision =
        ExplicitPermissionDecision::new(50_i64, "sess-1", PermissionDecision::AllowOnce).unwrap();
    let err = prompt_with_permission_policy(
        &mut client,
        &prompt,
        PermissionHandlingPolicy::OneShotExact(decision),
    )
    .expect_err("second distinct permission request must fail closed");
    assert!(matches!(
        err,
        PermissionClientError::OneShotAlreadyConsumed {
            consumed_request_id: PermissionRequestId::Integer(50),
            incoming_request_id: PermissionRequestId::Integer(51),
        }
    ));
    assert!(client.shutdown().expect("clean shutdown").success());

    let recorded_second = read_recorded_json(&record_second);
    assert_eq!(
        recorded_second[0]["result"]["outcome"],
        json!({"outcome": "selected", "optionId": "a1"})
    );
    assert_eq!(recorded_second[1]["id"], json!(51));
    assert_eq!(recorded_second[1]["error"]["code"], json!(-32601));
}

#[test]
fn refuses_non_permission_client_request_and_malformed_permission_frame_fail_closed() {
    let dir = TempDir::new("ag-perm-unexpected");

    // 1. Non-permission server request (e.g. fs/read_text_file)
    let record_fs = dir.path().join("fs.json");
    let fs_script = format!(
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})
_p = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": "fs-1",
    "method": "fs/read_text_file",
    "params": {{"path": "/etc/passwd"}},
}})
reply = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump(reply, f)
"#,
        record = record_fs.to_str().unwrap()
    );

    let mut client =
        AcpClient::connect(mock_python_command(&fs_script), fast_config()).expect("connect mock");
    let decision =
        ExplicitPermissionDecision::new("fs-1", "sess-1", PermissionDecision::AllowOnce).unwrap();
    let err = request_with_permission_policy(
        &mut client,
        "session/prompt",
        Some(json!({"sessionId": "sess-1", "prompt": [{"type": "text", "text": "hi"}]})),
        PermissionHandlingPolicy::OneShotExact(decision),
    )
    .expect_err("non-permission server request must fail closed");
    assert!(matches!(
        err,
        PermissionClientError::UnexpectedClientRequest {
            id: RpcRequestId::String(ref id),
            ref method,
            ..
        } if id == "fs-1" && method == "fs/read_text_file"
    ));
    assert!(client.shutdown().expect("clean shutdown").success());
    assert_eq!(
        read_recorded_json(&record_fs)["error"]["code"],
        json!(-32601)
    );

    // 2. Malformed session/request_permission (empty options)
    let record_malformed = dir.path().join("malformed.json");
    let malformed_script = format!(
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})
_p = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": 77,
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-1",
        "toolCall": {{"toolCallId": "tc-1"}},
        "options": [],
    }},
}})
reply = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump(reply, f)
"#,
        record = record_malformed.to_str().unwrap()
    );

    let mut client = AcpClient::connect(mock_python_command(&malformed_script), fast_config())
        .expect("connect mock");
    let decision =
        ExplicitPermissionDecision::new(77_i64, "sess-1", PermissionDecision::AllowOnce).unwrap();
    let err = request_with_permission_policy(
        &mut client,
        "session/prompt",
        Some(json!({"sessionId": "sess-1", "prompt": [{"type": "text", "text": "hi"}]})),
        PermissionHandlingPolicy::OneShotExact(decision),
    )
    .expect_err("malformed permission frame must fail closed");
    assert!(matches!(
        err,
        PermissionClientError::Permission(PermissionError::MalformedFrame(_))
    ));
    assert!(client.shutdown().expect("clean shutdown").success());
    assert_eq!(
        read_recorded_json(&record_malformed)["error"]["code"],
        json!(-32601)
    );
}

#[test]
fn unused_one_shot_decision_reports_none_and_never_leaks_to_next_rpc() {
    let dir = TempDir::new("ag-perm-no-leak");
    let record_path = dir.path().join("reply.json");
    let script = format!(
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": 1,
        "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
        "agentCapabilities": {{}},
    }},
}})

# First prompt finishes without requesting permission.
p1 = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": p1["id"],
    "result": {{"stopReason": "end_turn"}},
}})

# Second prompt sends permission request with the SAME id=99 from the unused decision.
p2 = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": 99,
    "method": "session/request_permission",
    "params": {{
        "sessionId": "sess-1",
        "toolCall": {{"toolCallId": "tc-late"}},
        "options": [{{"optionId": "a1", "name": "Allow once", "kind": "allow_once"}}],
    }},
}})
reply = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump(reply, f)
"#,
        record = record_path.to_str().unwrap()
    );

    let mut client =
        AcpClient::connect(mock_python_command(&script), fast_config()).expect("connect mock");
    let prompt = PromptRequest::text("sess-1", "hi").unwrap();
    let unused_decision =
        ExplicitPermissionDecision::new(99_i64, "sess-1", PermissionDecision::AllowOnce).unwrap();

    let first = prompt_with_permission_policy(
        &mut client,
        &prompt,
        PermissionHandlingPolicy::OneShotExact(unused_decision),
    )
    .expect("first prompt without permission request succeeds");
    assert_eq!(first.result["stopReason"], json!("end_turn"));
    assert!(first.handled_permission.is_none());

    let second_err = prompt_with_permission_policy(
        &mut client,
        &prompt,
        PermissionHandlingPolicy::FailClosed,
    )
    .expect_err("unused one-shot decision must never leak into subsequent RPC");
    assert!(matches!(
        second_err,
        PermissionClientError::Transport(RpcError::ClientRequestRefused {
            id: RpcRequestId::Integer(99),
            ..
        })
    ));

    assert!(client.shutdown().expect("clean shutdown").success());
    assert_eq!(
        read_recorded_json(&record_path)["error"]["code"],
        json!(-32601)
    );
}

#[test]
fn decision_constructors_reject_empty_inputs() {
    assert!(matches!(
        ExplicitPermissionDecision::new("   ", "sess-1", PermissionDecision::AllowOnce),
        Err(PermissionError::InvalidInput(_))
    ));
    assert!(matches!(
        ExplicitPermissionDecision::new(1_i64, "  ", PermissionDecision::AllowOnce),
        Err(PermissionError::InvalidInput(_))
    ));
    assert!(matches!(
        ExplicitPermissionDecision::new(
            1_i64,
            "sess-1",
            PermissionDecision::select_once("   ")
        ),
        Err(PermissionError::InvalidInput(_))
    ));
    let valid = ExplicitPermissionDecision::new(1_i64, "sess-1", PermissionDecision::Cancel)
        .expect("valid decision");
    assert!(matches!(
        valid.with_tool_call_id("  "),
        Err(PermissionError::InvalidInput(_))
    ));
}

#[test]
fn prompt_with_permission_policy_rejects_malformed_and_mismatched_prompt_replies() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {
        "protocolVersion": 1,
        "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
        "agentCapabilities": {},
    },
})

# 1) Missing stopReason in session/prompt result.
p1 = json.loads(sys.stdin.readline())
send({"jsonrpc": "2.0", "id": p1["id"], "result": {}})

# 2) Foreign sessionId echoed in session/prompt result.
p2 = json.loads(sys.stdin.readline())
send({
    "jsonrpc": "2.0",
    "id": p2["id"],
    "result": {"sessionId": "sess-other", "stopReason": "end_turn"},
})
"#;

    let mut client =
        AcpClient::connect(mock_python_command(script), fast_config()).expect("connect mock");
    let prompt = PromptRequest::text("sess-1", "check reply").expect("valid prompt");

    let err1 = prompt_with_permission_policy(&mut client, &prompt, PermissionHandlingPolicy::FailClosed)
        .expect_err("missing stopReason must fail closed");
    assert!(
        matches!(err1, PermissionClientError::Turn(_)),
        "expected Turn error for missing stopReason, got {err1:?}"
    );

    let err2 = prompt_with_permission_policy(&mut client, &prompt, PermissionHandlingPolicy::FailClosed)
        .expect_err("mismatched echoed sessionId must fail closed");
    assert!(
        matches!(err2, PermissionClientError::Turn(_)),
        "expected Turn error for mismatched sessionId, got {err2:?}"
    );

    assert!(client.shutdown().expect("clean shutdown").success());
}

#[test]
fn prompt_with_permission_policy_rejects_notification_buffer_overflow() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {
        "protocolVersion": 1,
        "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
        "agentCapabilities": {},
    },
})

p = json.loads(sys.stdin.readline())
for idx in range(3):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "sess-1",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": f"chunk-{idx}"},
            },
        },
    })
send({"jsonrpc": "2.0", "id": p["id"], "result": {"stopReason": "end_turn"}})
"#;

    let config = Config {
        max_notifications: 1,
        ..fast_config()
    };
    let mut client =
        AcpClient::connect(mock_python_command(script), config).expect("connect mock");
    let prompt = PromptRequest::text("sess-1", "overflow").expect("valid prompt");

    let err = prompt_with_permission_policy(&mut client, &prompt, PermissionHandlingPolicy::FailClosed)
        .expect_err("dropped notifications must fail closed");
    assert!(
        matches!(
            err,
            PermissionClientError::DroppedNotifications {
                operation: "session/prompt",
                dropped: 2,
            }
        ),
        "expected DroppedNotifications(2), got {err:?}"
    );

    assert!(client.shutdown().expect("clean shutdown").success());
}
