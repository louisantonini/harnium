//! Synthetic local-mock integration tests for bounded live streaming of Antigravity ACP
//! assistant text chunks (`capabilities::acp_stream` over `interfaces::acp::AcpClient`).
//!
//! Verification scope: synthetic local Python stdio mock process only. Never invokes `agy` or
//! `antigravity`, never accesses host user sessions or external networks, and makes no live TUI
//! synchrony claim.

#[path = "../src/harnesses/antigravity/interfaces"]
mod interfaces {
    #[allow(dead_code)]
    pub mod acp;
}

#[path = "../src/harnesses/antigravity/capabilities"]
mod capabilities {
    #[allow(dead_code)]
    pub mod acp_session;
    #[allow(dead_code)]
    pub mod acp_stream;
    #[allow(dead_code)]
    pub mod acp_turn;
}

use capabilities::acp_stream::{
    StreamError, StreamEvent, StreamLimits, StreamStatus, TruncationReason, VERIFICATION_SCOPE,
    stream_prompt_text,
};
use capabilities::acp_turn::{PromptRequest, StopReason};
use interfaces::acp::{AcpClient, Config, Error as TransportError};
use serde_json::json;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn mock_python_command(script: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-u", "-c", script]);
    cmd
}

fn fast_config() -> Config {
    Config {
        timeout: Duration::from_secs(3),
        shutdown_timeout: Duration::from_secs(2),
        ..Config::default()
    }
}

fn unique_temp_path(label: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "harnctl-acp-stream-{label}-{}-{stamp}",
        std::process::id()
    ))
}

#[test]
fn live_chunks_arrive_before_prompt_completion_via_gate_synchronization() {
    assert!(VERIFICATION_SCOPE.contains("synthetic"));
    assert!(VERIFICATION_SCOPE.contains("no live Antigravity CLI"));
    assert!(VERIFICATION_SCOPE.contains("no TUI synchrony"));

    let gate = unique_temp_path("gate");
    let gate_str = gate.to_string_lossy().into_owned();

    let script = format!(
        r#"
import json, os, sys, time

gate = {gate_literal}

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {{}}
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
                "agentCapabilities": {{"sessionCapabilities": {{"load": {{}}, "list": {{}}}}}}
            }}
        }})
    elif method == "session/prompt":
        sid = params["sessionId"]
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": sid,
                "update": {{
                    "sessionUpdate": "agent_message_chunk",
                    "content": {{"type": "text", "text": "hello "}}
                }}
            }}
        }})
        deadline = time.monotonic() + 3.0
        while not os.path.exists(gate):
            if time.monotonic() > deadline:
                sys.exit(2)
            time.sleep(0.01)
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": sid,
                "update": {{
                    "sessionUpdate": "agent_message_chunk",
                    "content": {{"type": "text", "text": "world"}}
                }}
            }}
        }})
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{"stopReason": "end_turn"}}
        }})
"#,
        gate_literal = serde_json::to_string(&gate_str).expect("json string")
    );

    let mut client = AcpClient::connect(mock_python_command(&script), fast_config()).expect("connect");
    let req = PromptRequest::text("sess-live-1", "say hello world").expect("prompt");
    let limits = StreamLimits {
        timeout: Duration::from_secs(3),
        ..StreamLimits::default()
    };

    let mut events = Vec::new();
    let summary = stream_prompt_text(&mut client, &req, limits, |event| {
        if let StreamEvent::Chunk { seq: 1, ref text, .. } = event {
            assert_eq!(text, "hello ");
            // Only release the server to send chunk 2 and end_turn AFTER chunk 1 was delivered.
            std::fs::write(&gate, b"go").map_err(|e| e.to_string())?;
        }
        events.push(event);
        Ok(())
    })
    .expect("live stream");

    let _ = std::fs::remove_file(&gate);
    assert_eq!(summary.session_id, "sess-live-1");
    assert_eq!(summary.emitted_chunks, 2);
    assert_eq!(summary.emitted_bytes, 11);
    assert_eq!(summary.ignored_foreign_session_updates, 0);
    assert_eq!(summary.ignored_non_text_updates, 0);
    assert!(matches!(
        summary.status,
        StreamStatus::Completed(ref r) if r.stop_reason == StopReason::EndTurn
    ));
    assert_eq!(
        events,
        vec![
            StreamEvent::Chunk {
                session_id: "sess-live-1".into(),
                seq: 1,
                text: "hello ".into(),
            },
            StreamEvent::Chunk {
                session_id: "sess-live-1".into(),
                seq: 2,
                text: "world".into(),
            },
            StreamEvent::Complete {
                session_id: "sess-live-1".into(),
                stop_reason: StopReason::EndTurn,
                chunks: 2,
                bytes: 11,
            },
        ]
    );
    let _ = client.shutdown();
}

#[test]
fn max_chunks_bound_stops_early_without_waiting_and_poisons_transport() {
    let script = r#"
import json, sys, time

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {"sessionCapabilities": {}}
            }
        })
    elif method == "session/prompt":
        sid = params["sessionId"]
        for chunk in ("one ", "two "):
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": chunk}
                    }
                }
            })
        # Deliberately stall forever; bounded stream must not wait for completion.
        time.sleep(30)
"#;

    let mut client = AcpClient::connect(mock_python_command(script), fast_config()).expect("connect");
    let req = PromptRequest::text("sess-bound-chunks", "count").expect("prompt");
    let limits = StreamLimits {
        max_chunks: Some(2),
        timeout: Duration::from_secs(3),
        ..StreamLimits::default()
    };

    let mut events = Vec::new();
    let summary = stream_prompt_text(&mut client, &req, limits, |event| {
        events.push(event);
        Ok(())
    })
    .expect("bounded stream");

    assert_eq!(summary.emitted_chunks, 2);
    assert_eq!(summary.emitted_bytes, 8);
    assert_eq!(
        summary.status,
        StreamStatus::Truncated(TruncationReason::MaxChunks)
    );
    assert_eq!(
        events.last(),
        Some(&StreamEvent::Truncated {
            session_id: "sess-bound-chunks".into(),
            reason: TruncationReason::MaxChunks,
            chunks: 2,
            bytes: 8,
        })
    );

    // Transport must be poisoned after early stop so stale frames cannot desynchronize later calls.
    assert!(matches!(
        client.request("session/list", Some(json!({}))),
        Err(TransportError::Closed)
    ));
}

#[test]
fn max_bytes_bound_truncates_on_utf8_boundary() {
    let script = r#"
import json, sys, time

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {"sessionCapabilities": {}}
            }
        })
    elif method == "session/prompt":
        sid = params["sessionId"]
        for chunk in ("aé", "🚀tail"):
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": chunk}
                    }
                }
            })
        time.sleep(30)
"#;

    // Case 1: 5 bytes -> "aé" (3 bytes) fits; "🚀" (4 bytes) does not fit in remaining 2 bytes.
    let mut client = AcpClient::connect(mock_python_command(script), fast_config()).expect("connect");
    let req = PromptRequest::text("sess-utf8-1", "hi").expect("prompt");
    let mut events = Vec::new();
    let summary = stream_prompt_text(
        &mut client,
        &req,
        StreamLimits {
            max_chunks: None,
            max_text_bytes: 5,
            timeout: Duration::from_secs(3),
        },
        |event| {
            events.push(event);
            Ok(())
        },
    )
    .expect("utf8 stream 5");
    assert_eq!(summary.emitted_chunks, 1);
    assert_eq!(summary.emitted_bytes, 3);
    assert_eq!(
        summary.status,
        StreamStatus::Truncated(TruncationReason::MaxBytes)
    );
    assert_eq!(
        events,
        vec![
            StreamEvent::Chunk {
                session_id: "sess-utf8-1".into(),
                seq: 1,
                text: "aé".into(),
            },
            StreamEvent::Truncated {
                session_id: "sess-utf8-1".into(),
                reason: TruncationReason::MaxBytes,
                chunks: 1,
                bytes: 3,
            },
        ]
    );

    // Case 2: 7 bytes -> "aé" (3 bytes) + "🚀" (4 bytes) = 7 bytes exact, "tail" truncated.
    let mut client2 = AcpClient::connect(mock_python_command(script), fast_config()).expect("connect");
    let req2 = PromptRequest::text("sess-utf8-2", "hi").expect("prompt");
    let mut events2 = Vec::new();
    let summary2 = stream_prompt_text(
        &mut client2,
        &req2,
        StreamLimits {
            max_chunks: None,
            max_text_bytes: 7,
            timeout: Duration::from_secs(3),
        },
        |event| {
            events2.push(event);
            Ok(())
        },
    )
    .expect("utf8 stream 7");
    assert_eq!(summary2.emitted_chunks, 2);
    assert_eq!(summary2.emitted_bytes, 7);
    assert_eq!(
        events2,
        vec![
            StreamEvent::Chunk {
                session_id: "sess-utf8-2".into(),
                seq: 1,
                text: "aé".into(),
            },
            StreamEvent::Chunk {
                session_id: "sess-utf8-2".into(),
                seq: 2,
                text: "🚀".into(),
            },
            StreamEvent::Truncated {
                session_id: "sess-utf8-2".into(),
                reason: TruncationReason::MaxBytes,
                chunks: 2,
                bytes: 7,
            },
        ]
    );
}

#[test]
fn filters_foreign_sessions_non_text_updates_and_prior_buffered_replay() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {"sessionCapabilities": {"load": {}}}
            }
        })
    elif method == "session/load":
        sid = params["sessionId"]
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "STALE_REPLAY"}
                }
            }
        })
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/prompt":
        sid = params["sessionId"]
        # Foreign session update
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "other-session",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "FOREIGN"}
                }
            }
        })
        # Non-text / non-agent updates
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "user_message_chunk",
                    "content": {"type": "text", "text": "USER_ECHO"}
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {"sessionUpdate": "usage_update", "used": 10, "size": 100}
            }
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "image", "data": "abc", "mimeType": "image/png"}
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": ""}
                }
            }
        })
        # Target live text chunk
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "LIVE_ONLY"}
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"stopReason": "end_turn"}
        })
"#;

    let mut client = AcpClient::connect(mock_python_command(script), fast_config()).expect("connect");
    // Deliberately leave a replayed notification buffered in AcpClient before streaming.
    client
        .request(
            "session/load",
            Some(json!({"sessionId": "sess-filter", "cwd": "/tmp", "mcpServers": []})),
        )
        .expect("load");
    assert_eq!(client.notifications().len(), 1);

    let req = PromptRequest::text("sess-filter", "go").expect("prompt");
    let mut chunks = Vec::new();
    let summary = stream_prompt_text(
        &mut client,
        &req,
        StreamLimits {
            timeout: Duration::from_secs(3),
            ..StreamLimits::default()
        },
        |event| {
            if let StreamEvent::Chunk { text, .. } = event {
                chunks.push(text);
            }
            Ok(())
        },
    )
    .expect("filtered stream");

    assert_eq!(chunks, vec!["LIVE_ONLY".to_string()]);
    assert_eq!(summary.emitted_chunks, 1);
    assert_eq!(summary.ignored_foreign_session_updates, 1);
    assert_eq!(summary.ignored_non_text_updates, 4);
    let _ = client.shutdown();
}

#[test]
fn handles_rpc_error_eof_timeout_refused_client_request_and_sink_error() {
    // 1. Mid-stream EOF
    let eof_script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    msg = json.loads(raw)
    if msg.get("method") == "initialize":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {
            "protocolVersion": 1,
            "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
            "agentCapabilities": {"sessionCapabilities": {}}
        }})
    elif msg.get("method") == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": msg["params"]["sessionId"],
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "partial"}}
        }})
        sys.exit(0)
"#;
    let mut client = AcpClient::connect(mock_python_command(eof_script), fast_config()).expect("connect");
    let req = PromptRequest::text("sess-eof", "go").expect("prompt");
    let mut seen = Vec::new();
    let err = stream_prompt_text(
        &mut client,
        &req,
        StreamLimits {
            timeout: Duration::from_secs(2),
            ..StreamLimits::default()
        },
        |event| {
            seen.push(event);
            Ok(())
        },
    )
    .expect_err("expected eof");
    assert!(matches!(
        err,
        StreamError::Transport(TransportError::UnexpectedEof { .. })
    ));
    assert_eq!(seen.len(), 1);

    // 2. Server-initiated client request fails closed
    let req_script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    msg = json.loads(raw)
    if msg.get("method") == "initialize":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {
            "protocolVersion": 1,
            "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
            "agentCapabilities": {"sessionCapabilities": {}}
        }})
    elif msg.get("method") == "session/prompt":
        send({"jsonrpc": "2.0", "id": 99, "method": "session/request_permission", "params": {}})
        # Read refusal
        refusal = json.loads(sys.stdin.readline())
        assert refusal["id"] == 99 and refusal["error"]["code"] == -32601
        break
"#;
    let mut client = AcpClient::connect(mock_python_command(req_script), fast_config()).expect("connect");
    let req = PromptRequest::text("sess-refuse", "go").expect("prompt");
    let err = stream_prompt_text(
        &mut client,
        &req,
        StreamLimits {
            timeout: Duration::from_secs(2),
            ..StreamLimits::default()
        },
        |_| Ok(()),
    )
    .expect_err("expected refusal");
    assert!(matches!(
        err,
        StreamError::Transport(TransportError::ClientRequestRefused { .. })
    ));

    // 3. Sink error aborts immediately and poisons transport
    let sink_script = r#"
import json, sys, time

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    msg = json.loads(raw)
    if msg.get("method") == "initialize":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {
            "protocolVersion": 1,
            "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
            "agentCapabilities": {"sessionCapabilities": {}}
        }})
    elif msg.get("method") == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": msg["params"]["sessionId"],
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "boom"}}
        }})
        time.sleep(30)
"#;
    let mut client = AcpClient::connect(mock_python_command(sink_script), fast_config()).expect("connect");
    let req = PromptRequest::text("sess-sink", "go").expect("prompt");
    let err = stream_prompt_text(
        &mut client,
        &req,
        StreamLimits {
            timeout: Duration::from_secs(2),
            ..StreamLimits::default()
        },
        |_| Err("broken pipe".into()),
    )
    .expect_err("expected sink error");
    assert!(matches!(err, StreamError::Sink(ref m) if m == "broken pipe"));
    assert!(matches!(
        client.request("session/list", Some(json!({}))),
        Err(TransportError::Closed)
    ));
}
