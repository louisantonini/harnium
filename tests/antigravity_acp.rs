//! Synthetic local-mock integration tests for `src/harnesses/antigravity/interfaces/acp.rs`.
//!
//! Verification scope: exercises the bounded JSON-RPC 2.0 stdio client against disposable local
//! Python mock subprocesses modeled on the observed Antigravity 1.5.31 ACP handshake and message
//! shapes. Never invokes `agy`/`antigravity`, never accesses user sessions or external networks.

#[path = "../src/harnesses/antigravity/interfaces/acp.rs"]
mod acp;

use acp::{
    ACP_PROTOCOL_VERSION, AcpClient, ClientInfo, Config, EXPECTED_AGENT_NAME, Error, RequestId,
    TARGET_ANTIGRAVITY_REVISION,
};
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

#[test]
fn handshake_validates_capabilities_matches_ids_and_exposes_updates() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
assert init["jsonrpc"] == "2.0", init
assert init["id"] == 1
assert init["method"] == "initialize"
assert init["params"]["protocolVersion"] == 1
assert init["params"]["clientInfo"]["name"] == "harnctl-test"
assert init["params"]["clientCapabilities"] == {}

send({
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {
        "protocolVersion": 1,
        "agentInfo": {
            "name": "Antigravity ACP Server",
            "version": "1.5.31",
        },
        "agentCapabilities": {
            "sessionCapabilities": {
                "resume": {},
                "close": {},
                "load": {},
                "list": {},
                "additionalDirectories": {},
                "fork": {},
            },
            "_meta": {
                "antigravity": {
                    "systemPrompt": {"append": True}
                }
            },
        },
    },
})

for raw in sys.stdin:
    msg = json.loads(raw)
    assert msg["jsonrpc"] == "2.0", msg
    method = msg["method"]
    if method == "session/new":
        assert msg["params"]["cwd"] == "/tmp/fake-workspace"
        assert msg["params"]["mcpServers"] == []
        send({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {
                "sessionId": "sess-abc",
                "models": ["default"],
                "modes": ["code"],
                "configOptions": [],
                "_meta": {"source": "mock"},
            },
        })
    elif method == "session/prompt":
        # Interleave session/update chunks, a non-session notification, and a stale response ID.
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-abc",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "Hello "},
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "telemetry/ping",
            "params": {"seq": 1},
        })
        send({
            "jsonrpc": "2.0",
            "id": 9999,
            "result": {"stale": True},
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-abc",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "world"},
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-abc",
                "update": {
                    "sessionUpdate": "usage_update",
                    "used": 42,
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {"stopReason": "end_turn"},
        })
    elif method == "session/load":
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": msg["params"]["sessionId"],
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "replayed"},
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {},
        })
    elif method == "session/cancel":
        assert "id" not in msg, msg
        assert msg["params"]["sessionId"] == "sess-abc"
    elif method == "test/fail":
        send({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "error": {"code": -32602, "message": "invalid params", "data": {"field": "cwd"}},
        })
"#;

    let config = Config {
        client_info: ClientInfo::new("harnctl-test", "0.1.0"),
        ..Config::default()
    };

    let mut client =
        AcpClient::connect(mock_python_command(script), config).expect("connect mock ACP server");
    assert!(client.child_id() > 0);

    let init = client.initialize_result();
    assert_eq!(init.protocol_version, ACP_PROTOCOL_VERSION);
    assert_eq!(init.agent_info.name, EXPECTED_AGENT_NAME);
    assert_eq!(init.agent_info.version, TARGET_ANTIGRAVITY_REVISION);
    assert!(init.agent_capabilities.session.resume);
    assert!(init.agent_capabilities.session.close);
    assert!(init.agent_capabilities.session.load);
    assert!(init.agent_capabilities.session.list);
    assert!(init.agent_capabilities.session.additional_directories);
    assert!(init.agent_capabilities.session.fork);
    assert_eq!(
        init.agent_capabilities
            .meta
            .as_ref()
            .and_then(|m| m.pointer("/antigravity/systemPrompt/append")),
        Some(&Value::Bool(true))
    );

    let created = client
        .request(
            "session/new",
            Some(json!({ "cwd": "/tmp/fake-workspace", "mcpServers": [] })),
        )
        .expect("session/new");
    assert_eq!(created["sessionId"], json!("sess-abc"));

    let prompt_result = client
        .request(
            "session/prompt",
            Some(json!({ "sessionId": "sess-abc", "prompt": [{"type": "text", "text": "hi"}] })),
        )
        .expect("session/prompt");
    assert_eq!(prompt_result["stopReason"], json!("end_turn"));

    let updates = client.drain_session_updates();
    assert_eq!(updates.len(), 3);
    assert_eq!(updates[0].text_chunk(), Some("Hello "));
    assert_eq!(updates[1].text_chunk(), Some("world"));
    assert_eq!(updates[2].kind.as_deref(), Some("usage_update"));
    assert_eq!(updates[2].text_chunk(), None);

    // Non-session notification was preserved when draining session updates.
    assert_eq!(client.notifications().len(), 1);
    let others = client.drain_notifications();
    assert_eq!(others.len(), 1);
    assert_eq!(others[0].method, "telemetry/ping");
    assert_eq!(client.dropped_notifications(), 0);

    let _ = client
        .request("session/load", Some(json!({ "sessionId": "sess-abc" })))
        .expect("session/load");
    let replayed = client.drain_session_updates();
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].session_id.as_deref(), Some("sess-abc"));
    assert_eq!(replayed[0].text_chunk(), Some("replayed"));

    client
        .notify("session/cancel", Some(json!({ "sessionId": "sess-abc" })))
        .expect("send notification");

    let err = client
        .request("test/fail", None)
        .expect_err("expected RPC error");
    match err {
        Error::Rpc(rpc) => {
            assert_eq!(rpc.code, -32602);
            assert_eq!(rpc.message, "invalid params");
            assert_eq!(rpc.data, Some(json!({ "field": "cwd" })));
        }
        other => panic!("expected Error::Rpc, got {other:?}"),
    }

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success(), "expected exit 0, got {status}");
}

#[test]
fn rejects_protocol_and_agent_version_mismatches() {
    let make_script = |proto: u64, name: &str, version: &str| {
        format!(
            r#"
import json, sys
init = json.loads(sys.stdin.readline())
sys.stdout.write(json.dumps({{
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {{
        "protocolVersion": {proto},
        "agentInfo": {{"name": {name:?}, "version": {version:?}}},
        "agentCapabilities": {{}},
    }},
}}) + "\n")
sys.stdout.flush()
"#
        )
    };

    let err = AcpClient::connect(
        mock_python_command(&make_script(
            2,
            EXPECTED_AGENT_NAME,
            TARGET_ANTIGRAVITY_REVISION,
        )),
        Config::default(),
    )
    .err()
    .expect("protocol mismatch must fail");
    assert!(matches!(
        err,
        Error::ProtocolVersionMismatch {
            expected: 1,
            actual: 2
        }
    ));

    let err = AcpClient::connect(
        mock_python_command(&make_script(
            1,
            "Other ACP Server",
            TARGET_ANTIGRAVITY_REVISION,
        )),
        Config::default(),
    )
    .err()
    .expect("agent name mismatch must fail");
    assert!(matches!(
        err,
        Error::AgentNameMismatch { ref actual, .. } if actual == "Other ACP Server"
    ));

    let err = AcpClient::connect(
        mock_python_command(&make_script(1, EXPECTED_AGENT_NAME, "1.5.30")),
        Config::default(),
    )
    .err()
    .expect("agent version mismatch must fail");
    assert!(matches!(
        err,
        Error::AgentVersionMismatch { ref expected, ref actual }
            if expected == "1.5.31" && actual == "1.5.30"
    ));
}

#[test]
fn refuses_server_initiated_client_requests_and_writes_jsonrpc_rejection() {
    let dir = TempDir::new("ag-acp-refuse");
    let record_path = dir.path().join("rejection.json");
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

_req = json.loads(sys.stdin.readline())
send({{
    "jsonrpc": "2.0",
    "id": "perm-7",
    "method": "session/request_permission",
    "params": {{"sessionId": "sess-1", "toolCall": {{"title": "run shell"}}}},
}})

rejection = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump(rejection, f)
"#,
        record = record_path.to_str().unwrap()
    );

    let mut client = AcpClient::connect(mock_python_command(&script), Config::default())
        .expect("connect mock server");
    let err = client
        .request("session/prompt", Some(json!({ "sessionId": "sess-1" })))
        .expect_err("server-initiated client request must fail closed");
    match err {
        Error::ClientRequestRefused { id, method, params } => {
            assert_eq!(id, RequestId::String("perm-7".to_string()));
            assert_eq!(method, "session/request_permission");
            assert_eq!(
                params.as_ref().and_then(|p| p.get("sessionId")),
                Some(&json!("sess-1"))
            );
        }
        other => panic!("expected Error::ClientRequestRefused, got {other:?}"),
    }

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success());

    let recorded: Value =
        serde_json::from_str(&fs::read_to_string(&record_path).expect("read rejection"))
            .expect("parse rejection");
    assert_eq!(recorded["jsonrpc"], json!("2.0"));
    assert_eq!(recorded["id"], json!("perm-7"));
    assert_eq!(recorded["error"]["code"], json!(-32601));
}

#[test]
fn enforces_request_and_shutdown_deadlines() {
    let script = r#"
import json, sys, time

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
_ = sys.stdin.readline()
time.sleep(5)
"#;

    let config = Config {
        timeout: Duration::from_secs(5),
        shutdown_timeout: Duration::from_millis(150),
        ..Config::default()
    };

    let mut client =
        AcpClient::connect(mock_python_command(script), config).expect("connect mock server");
    let err = client
        .request_with_timeout("session/prompt", None, Duration::from_millis(250))
        .expect_err("expected per-request timeout");
    assert!(
        matches!(err, Error::Timeout { ref method, .. } if method == "session/prompt"),
        "expected Timeout, got {err:?}"
    );

    let shutdown_err = client.shutdown().expect_err("expected shutdown timeout");
    assert!(matches!(shutdown_err, Error::ShutdownTimeout { .. }));
}

#[test]
fn enforces_frame_size_interleaved_limit_and_notification_cap() {
    let big_frame_script = r#"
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
req = json.loads(sys.stdin.readline())
send({"jsonrpc": "2.0", "id": req["id"], "result": {"blob": "x" * 2048}})
"#;

    let mut client = AcpClient::connect(
        mock_python_command(big_frame_script),
        Config {
            max_line_bytes: 512,
            ..Config::default()
        },
    )
    .expect("connect mock server");
    let err = client
        .request("big/frame", None)
        .expect_err("expected FrameTooLarge");
    assert!(matches!(err, Error::FrameTooLarge { limit: 512 }));
    let _ = client.shutdown();

    let cap_script = r#"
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
req1 = json.loads(sys.stdin.readline())
for i in range(4):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "s1",
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": str(i)}},
        },
    })
send({"jsonrpc": "2.0", "id": req1["id"], "result": {"ok": True}})

_req2 = json.loads(sys.stdin.readline())
for i in range(10):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"i": i}})
"#;

    let mut client = AcpClient::connect(
        mock_python_command(cap_script),
        Config {
            max_notifications: 2,
            max_interleaved_messages: 5,
            ..Config::default()
        },
    )
    .expect("connect mock server");
    let res = client.request("first/call", None).expect("first call");
    assert_eq!(res["ok"], json!(true));
    assert_eq!(client.take_dropped_notifications(), 2);
    assert_eq!(client.dropped_notifications(), 0);
    let kept = client.drain_session_updates();
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0].text_chunk(), Some("2"));
    assert_eq!(kept[1].text_chunk(), Some("3"));

    let err = client
        .request("flood/call", None)
        .expect_err("expected InterleavedMessageLimit");
    assert!(matches!(
        err,
        Error::InterleavedMessageLimit { limit: 5, .. }
    ));
    let _ = client.shutdown();
}

#[test]
fn rejects_non_jsonrpc_2_0_frames_and_reports_unexpected_eof() {
    let bad_proto_script = r#"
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
req = json.loads(sys.stdin.readline())
send({"id": req["id"], "result": {"missing_jsonrpc": True}})
"#;

    let mut client = AcpClient::connect(mock_python_command(bad_proto_script), Config::default())
        .expect("connect mock server");
    let err = client
        .request("bad/frame", None)
        .expect_err("missing jsonrpc field must fail");
    assert!(matches!(err, Error::InvalidMessage(_)));
    let _ = client.shutdown();

    let eof_script = r#"
import json, sys

init = json.loads(sys.stdin.readline())
sys.stdout.write(json.dumps({
    "jsonrpc": "2.0",
    "id": init["id"],
    "result": {
        "protocolVersion": 1,
        "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
        "agentCapabilities": {},
    },
}) + "\n")
sys.stdout.flush()
_ = sys.stdin.readline()
sys.exit(0)
"#;

    let mut client = AcpClient::connect(mock_python_command(eof_script), Config::default())
        .expect("connect mock server");
    let err = client
        .request("abrupt/method", None)
        .expect_err("expected UnexpectedEof");
    assert!(matches!(
        err,
        Error::UnexpectedEof { ref method } if method == "abrupt/method"
    ));
    let status = client.shutdown().expect("reap exited child");
    assert!(status.success());
}
