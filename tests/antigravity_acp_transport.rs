//! Dedicated synthetic local-mock tests for Antigravity ACP transport hardening in
//! `src/harnesses/antigravity/interfaces/acp.rs`:
//! - Bounded non-blocking `stdin` writes respecting wall-clock deadlines.
//! - Rejection of malformed JSON-RPC IDs (`null`, empty/whitespace strings) and empty/whitespace
//!   methods or mixed request/response frames.
//! - Fail-closed transport poisoning on oversized inbound frames (`Error::FrameTooLarge`).
//!
//! Verification scope: disposable local Python stdio mock processes only with cleared
//! environments. Never invokes `agy`/`antigravity`, never accesses user data or external networks.

#[allow(dead_code)]
#[path = "../src/harnesses/antigravity/interfaces/acp.rs"]
mod acp;

use acp::{AcpClient, Config, Error};
use serde_json::json;
use std::process::Command;
use std::time::{Duration, Instant};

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
        shutdown_timeout: Duration::from_millis(200),
        ..Config::default()
    }
}

const INIT_HANDSHAKE_PY: &str = r#"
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
"#;

#[test]
fn bounded_stdin_write_times_out_and_poisons_after_partial_write() {
    let script = format!(
        "{INIT_HANDSHAKE_PY}\n# Stop reading stdin so a large request fills the pipe buffer.\ntime.sleep(5)\n"
    );

    let mut client =
        AcpClient::connect(mock_python_command(&script), fast_config()).expect("connect mock");

    // 512 KiB exceeds standard OS pipe buffers (16-64 KiB) so write_frame_until must hit WouldBlock
    // and enforce the request deadline rather than blocking indefinitely.
    let huge_payload = "A".repeat(512 * 1024);
    let started = Instant::now();
    let err = client
        .request_with_timeout(
            "session/prompt",
            Some(json!({ "blob": huge_payload })),
            Duration::from_millis(200),
        )
        .expect_err("large write to blocked stdin must time out");
    let elapsed = started.elapsed();

    assert!(
        matches!(err, Error::Timeout { ref method, .. } if method == "session/prompt"),
        "expected Timeout, got {err:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "bounded stdin write took too long: {elapsed:?}"
    );

    // Partial write poisoned the transport so subsequent writes cannot corrupt framing.
    assert!(matches!(
        client.request("after/partial", None),
        Err(Error::Closed)
    ));
    assert!(matches!(
        client.notify("after/partial", None),
        Err(Error::Closed)
    ));

    let shutdown_err = client.shutdown().expect_err("sleeping child hits shutdown timeout");
    assert!(matches!(shutdown_err, Error::ShutdownTimeout { .. }));
}

#[test]
fn bounded_stdin_notify_respects_configured_timeout() {
    let script = format!("{INIT_HANDSHAKE_PY}\ntime.sleep(5)\n");

    let config = Config {
        timeout: Duration::from_millis(750),
        shutdown_timeout: Duration::from_millis(200),
        ..Config::default()
    };
    let mut client =
        AcpClient::connect(mock_python_command(&script), config).expect("connect mock");

    let huge_payload = "B".repeat(512 * 1024);
    let started = Instant::now();
    let err = client
        .notify("session/cancel", Some(json!({ "pad": huge_payload })))
        .expect_err("large notify to blocked stdin must time out");
    let elapsed = started.elapsed();

    assert!(
        matches!(err, Error::Timeout { ref method, .. } if method == "session/cancel"),
        "expected Timeout, got {err:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "bounded notify write took too long: {elapsed:?}"
    );

    assert!(matches!(
        client.notify("after/notify_timeout", None),
        Err(Error::Closed)
    ));
    let _ = client.shutdown();
}

#[test]
fn rejects_malformed_ids_and_methods_fail_closed() {
    let malformed_frames = [
        // Server-initiated request with `id: null` must NOT be misclassified as a Notification.
        r#"{"jsonrpc":"2.0","id":null,"method":"session/request_permission","params":{"sessionId":"s1"}}"#,
        // Empty and whitespace-only string IDs on server requests.
        r#"{"jsonrpc":"2.0","id":"","method":"session/request_permission"}"#,
        r#"{"jsonrpc":"2.0","id":"   ","method":"session/request_permission"}"#,
        // Empty and whitespace-only method names on notifications.
        r#"{"jsonrpc":"2.0","method":""}"#,
        r#"{"jsonrpc":"2.0","method":"   "}"#,
        // Empty and whitespace-only string IDs on responses.
        r#"{"jsonrpc":"2.0","id":"","result":{}}"#,
        r#"{"jsonrpc":"2.0","id":"   ","result":{}}"#,
        // Mixed request/response frame carrying both `method` and `result`.
        r#"{"jsonrpc":"2.0","id":2,"method":"session/prompt","result":{"ok":true}}"#,
    ];

    for frame in malformed_frames {
        let script = format!(
            "{INIT_HANDSHAKE_PY}\n_ = sys.stdin.readline()\nsys.stdout.write({frame:?} + \"\\n\")\nsys.stdout.flush()\n"
        );
        let mut client =
            AcpClient::connect(mock_python_command(&script), fast_config()).expect("connect mock");
        let err = client
            .request("session/prompt", None)
            .expect_err("malformed frame must fail closed");
        assert!(
            matches!(err, Error::InvalidMessage(_)),
            "expected InvalidMessage for `{frame}`, got {err:?}"
        );
        // Malformed `id: null` request must never be buffered as a notification.
        assert!(
            client.notifications().is_empty(),
            "malformed frame `{frame}` leaked into notification buffer"
        );
        let status = client.shutdown().expect("clean shutdown");
        assert!(status.success());
    }
}

#[test]
fn oversized_frame_poisons_transport_and_blocks_followup_io() {
    let script = format!(
        r#"{INIT_HANDSHAKE_PY}
req = json.loads(sys.stdin.readline())
send({{"jsonrpc": "2.0", "id": req["id"], "result": {{"blob": "x" * 1024}}}})
# Stay alive waiting for EOF so shutdown verifies child cleanup.
for _ in sys.stdin:
    pass
"#
    );

    let config = Config {
        max_line_bytes: 256,
        ..fast_config()
    };
    let mut client =
        AcpClient::connect(mock_python_command(&script), config).expect("connect mock");

    let err = client
        .request("big/frame", None)
        .expect_err("oversized frame must fail");
    assert!(matches!(err, Error::FrameTooLarge { limit: 256 }));

    // Follow-up calls must fail closed immediately with Error::Closed rather than writing
    // new requests or repeatedly hitting stale bytes in read_buf.
    assert!(matches!(
        client.request("after/big", None),
        Err(Error::Closed)
    ));
    assert!(matches!(
        client.notify("after/big", None),
        Err(Error::Closed)
    ));

    let status = client.shutdown().expect("clean shutdown after poison");
    assert!(status.success());
}

#[test]
fn oversized_unterminated_trailing_frame_poisons_transport() {
    let script = format!(
        r#"{INIT_HANDSHAKE_PY}
_ = sys.stdin.readline()
sys.stdout.write("x" * 600)
sys.stdout.flush()
"#
    );

    let config = Config {
        max_line_bytes: 256,
        ..fast_config()
    };
    let mut client =
        AcpClient::connect(mock_python_command(&script), config).expect("connect mock");

    let err = client
        .request("big/eof", None)
        .expect_err("oversized unterminated frame must fail");
    assert!(matches!(err, Error::FrameTooLarge { limit: 256 }));
    assert!(matches!(
        client.request("after/big_eof", None),
        Err(Error::Closed)
    ));

    let status = client.shutdown().expect("reap exited child");
    assert!(status.success());
}

#[test]
fn refusal_write_failure_surfaces_error_and_poisons_transport() {
    let script = format!(
        r#"{INIT_HANDSHAKE_PY}
import os
_ = sys.stdin.readline()
# Close stdin fd before emitting the server-initiated client request so the client's
# -32601 refusal write deterministically fails with EPIPE.
os.close(0)
send({{
    "jsonrpc": "2.0",
    "id": "perm-broken-pipe",
    "method": "session/request_permission",
    "params": {{"sessionId": "sess-1"}},
}})
"#
    );

    let mut client =
        AcpClient::connect(mock_python_command(&script), fast_config()).expect("connect mock");

    let err = client
        .request("session/prompt", None)
        .expect_err("failed refusal write must surface transport error");
    assert!(
        matches!(err, Error::Io(_)),
        "expected Error::Io from failed refusal write, got {err:?}"
    );
    assert!(matches!(
        client.request("after/refusal_write_err", None),
        Err(Error::Closed)
    ));

    let status = client.shutdown().expect("reap child");
    assert!(status.success());
}
