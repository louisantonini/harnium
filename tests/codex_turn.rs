#[path = "."]
mod interfaces {
    #[allow(dead_code)]
    #[path = "../src/harnesses/codex/interfaces/app_server.rs"]
    pub mod app_server;
}

#[path = "."]
mod capabilities {
    #[path = "."]
    pub mod turn {
        #[allow(dead_code)]
        #[path = "../src/harnesses/codex/capabilities/turn/rpc.rs"]
        pub mod rpc;
    }
}

use capabilities::turn::rpc::{
    TurnControlError, TurnInterruptRequest, TurnLifecycleEvent, TurnStatus, TurnSteerRequest,
    TurnTarget, interrupt_turn, interrupt_turn_and_wait, parse_turn_notification, steer_turn,
};
use interfaces::app_server::{
    AppServerClient, Config, Error, TARGET_CODEX_REVISION, codex_stdio_command,
};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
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
fn steer_turn_sends_exact_v2_wire_payload_and_validates_response() {
    let dir = TempDir::new("turn-steer-ok");
    let record_path = dir.path().join("steer.json");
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
_ = sys.stdin.readline()

req = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump(req, f)
send({{"id": req["id"], "result": {{"turnId": req["params"]["expectedTurnId"]}}}})
"#,
        record = record_path.to_str().unwrap()
    );

    let mut client = AppServerClient::connect(mock_python_command(&script), Config::default())
        .expect("connect mock server");
    let target = TurnTarget::new("thr_alpha", "turn_active_1").expect("valid target");
    let request = TurnSteerRequest::text(target, "switch to unit tests")
        .with_client_user_message_id("client_msg_7");

    let outcome = steer_turn(&mut client, &request).expect("steer succeeds");
    assert_eq!(outcome.thread_id, "thr_alpha");
    assert_eq!(outcome.turn_id, "turn_active_1");

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success());

    let recorded: Value =
        serde_json::from_str(&fs::read_to_string(&record_path).expect("read recorded request"))
            .expect("parse recorded request");
    assert_eq!(recorded["method"], json!("turn/steer"));
    assert_eq!(
        recorded["params"],
        json!({
            "threadId": "thr_alpha",
            "expectedTurnId": "turn_active_1",
            "input": [{
                "type": "text",
                "text": "switch to unit tests",
                "text_elements": [],
            }],
            "clientUserMessageId": "client_msg_7",
        })
    );
}

#[test]
fn steer_turn_rejects_mismatched_response_turn_id() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({
    "id": init["id"],
    "result": {
        "userAgent": "codex-mock/0.179.0",
        "codexHome": "/tmp/mock",
        "platformFamily": "unix",
        "platformOs": "macos",
    },
})
_ = sys.stdin.readline()

req = json.loads(sys.stdin.readline())
send({"id": req["id"], "result": {"turnId": "turn_other"}})
"#;

    let mut client = AppServerClient::connect(mock_python_command(script), Config::default())
        .expect("connect mock server");
    let target = TurnTarget::new("thr_alpha", "turn_expected").expect("valid target");
    let request = TurnSteerRequest::text(target, "keep going");

    let err = steer_turn(&mut client, &request).expect_err("must fail on turnId mismatch");
    assert!(matches!(
        err,
        TurnControlError::TurnIdMismatch {
            ref expected,
            ref actual,
        } if expected == "turn_expected" && actual == "turn_other"
    ));

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success());
}

#[test]
fn steer_turn_propagates_rpc_errors_for_mismatch_and_idle_turn() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({
    "id": init["id"],
    "result": {
        "userAgent": "codex-mock/0.179.0",
        "codexHome": "/tmp/mock",
        "platformFamily": "unix",
        "platformOs": "macos",
    },
})
_ = sys.stdin.readline()

for raw in sys.stdin:
    req = json.loads(raw)
    expected = req["params"]["expectedTurnId"]
    if expected == "wrong":
        send({
            "id": req["id"],
            "error": {"code": -32600, "message": "expected active turn id `wrong` but found `actual`"},
        })
    else:
        send({
            "id": req["id"],
            "error": {"code": -32600, "message": "no active turn to steer"},
        })
"#;

    let mut client = AppServerClient::connect(mock_python_command(script), Config::default())
        .expect("connect mock server");

    let mismatch_req = TurnSteerRequest::text(
        TurnTarget::new("thr_1", "wrong").expect("valid target"),
        "steer",
    );
    let err = steer_turn(&mut client, &mismatch_req).expect_err("mismatch error");
    assert!(matches!(
        err,
        TurnControlError::Transport(Error::Rpc(ref rpc))
            if rpc.code == -32600 && rpc.message.contains("expected active turn id")
    ));

    let idle_req = TurnSteerRequest::text(
        TurnTarget::new("thr_1", "idle_turn").expect("valid target"),
        "steer",
    );
    let err = steer_turn(&mut client, &idle_req).expect_err("idle error");
    assert!(matches!(
        err,
        TurnControlError::Transport(Error::Rpc(ref rpc))
            if rpc.code == -32600 && rpc.message == "no active turn to steer"
    ));

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success());
}

#[test]
fn steer_and_interrupt_reject_invalid_targets_and_empty_input_before_rpc() {
    let dir = TempDir::new("turn-precheck");
    let calls_path = dir.path().join("unexpected_calls.jsonl");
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
_ = sys.stdin.readline()

for raw in sys.stdin:
    with open({calls:?}, "a") as f:
        f.write(raw)
"#,
        calls = calls_path.to_str().unwrap()
    );

    let mut client = AppServerClient::connect(mock_python_command(&script), Config::default())
        .expect("connect mock server");

    let empty_turn_steer = TurnSteerRequest::text(
        TurnTarget {
            thread_id: "thr_1".into(),
            expected_turn_id: String::new(),
        },
        "hello",
    );
    assert!(matches!(
        steer_turn(&mut client, &empty_turn_steer),
        Err(TurnControlError::InvalidTarget(_))
    ));

    let empty_text_steer = TurnSteerRequest::text(
        TurnTarget::new("thr_1", "turn_1").expect("valid target"),
        "   ",
    );
    assert!(matches!(
        steer_turn(&mut client, &empty_text_steer),
        Err(TurnControlError::InvalidInput(_))
    ));

    // Empty turnId must be rejected locally so Codex's untargeted startup interrupt is never sent.
    let untargeted_interrupt = TurnInterruptRequest::new(TurnTarget {
        thread_id: "thr_1".into(),
        expected_turn_id: String::new(),
    });
    assert!(matches!(
        interrupt_turn(&mut client, &untargeted_interrupt),
        Err(TurnControlError::InvalidTarget(_))
    ));

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success());
    assert!(
        !calls_path.exists(),
        "invalid turn control requests must fail before sending any RPC frame"
    );
}

#[test]
fn interrupt_turn_and_wait_observes_interrupted_completion() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({
    "id": init["id"],
    "result": {
        "userAgent": "codex-mock/0.179.0",
        "codexHome": "/tmp/mock",
        "platformFamily": "unix",
        "platformOs": "macos",
    },
})
_ = sys.stdin.readline()

req = json.loads(sys.stdin.readline())
assert req["method"] == "turn/interrupt"
assert req["params"] == {"threadId": "thr_9", "turnId": "turn_9"}
send({"id": req["id"], "result": {}})
send({"method": "item/agentMessage/delta", "params": {"delta": "ignored"}})
send({
    "method": "turn/completed",
    "params": {
        "threadId": "thr_9",
        "turn": {"id": "turn_9", "status": "interrupted"},
    },
})
"#;

    let mut client = AppServerClient::connect(mock_python_command(script), Config::default())
        .expect("connect mock server");
    let request = TurnInterruptRequest::new(TurnTarget::new("thr_9", "turn_9").unwrap());

    let outcome = interrupt_turn_and_wait(&mut client, &request, Duration::from_secs(2))
        .expect("interrupt succeeds");
    assert_eq!(outcome.thread_id, "thr_9");
    assert_eq!(outcome.turn_id, "turn_9");
    assert_eq!(outcome.terminal_status, Some(TurnStatus::Interrupted));
    assert!(outcome.is_interrupted());

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success());
}

#[test]
fn interrupt_turn_rejects_non_empty_or_non_object_response() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
send({
    "id": init["id"],
    "result": {
        "userAgent": "codex-mock/0.179.0",
        "codexHome": "/tmp/mock",
        "platformFamily": "unix",
        "platformOs": "macos",
    },
})
_ = sys.stdin.readline()

req = json.loads(sys.stdin.readline())
send({"id": req["id"], "result": {"extra": True}})
"#;

    let mut client = AppServerClient::connect(mock_python_command(script), Config::default())
        .expect("connect mock server");
    let request = TurnInterruptRequest::new(TurnTarget::new("thr_1", "turn_1").unwrap());

    let err = interrupt_turn(&mut client, &request).expect_err("non-empty response must fail");
    assert!(matches!(
        err,
        TurnControlError::Transport(Error::InvalidMessage(_))
    ));

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success());
}

// --- Isolated local loopback fake Responses SSE server for real Codex 0.179.0 verification ---

struct Gate {
    released: Mutex<bool>,
    cvar: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            released: Mutex::new(false),
            cvar: Condvar::new(),
        })
    }

    fn release(&self) {
        let mut guard = self.released.lock().unwrap();
        *guard = true;
        self.cvar.notify_all();
    }

    fn wait_timeout(&self, timeout: Duration) {
        let guard = self.released.lock().unwrap();
        let _ = self.cvar.wait_timeout_while(guard, timeout, |r| !*r);
    }
}

struct PlannedResponse {
    response_id: String,
    item_id: String,
    text: String,
    hold_gate: Option<Arc<Gate>>,
}

struct LocalResponsesServer {
    port: u16,
    stop: Arc<AtomicBool>,
    captured_bodies: Arc<Mutex<Vec<Value>>>,
    unexpected_paths: Arc<Mutex<Vec<String>>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LocalResponsesServer {
    fn start(plan: Vec<PlannedResponse>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback responses server");
        let port = listener.local_addr().unwrap().port();
        listener
            .set_nonblocking(true)
            .expect("set nonblocking listener");

        let stop = Arc::new(AtomicBool::new(false));
        let queue = Arc::new(Mutex::new(VecDeque::from(plan)));
        let captured_bodies = Arc::new(Mutex::new(Vec::new()));
        let unexpected_paths = Arc::new(Mutex::new(Vec::new()));

        let stop_bg = Arc::clone(&stop);
        let queue_bg = Arc::clone(&queue);
        let bodies_bg = Arc::clone(&captured_bodies);
        let unexpected_bg = Arc::clone(&unexpected_paths);

        let handle = thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let q = Arc::clone(&queue_bg);
                        let b = Arc::clone(&bodies_bg);
                        let u = Arc::clone(&unexpected_bg);
                        workers.push(thread::spawn(move || {
                            handle_http_connection(stream, q, b, u);
                        }));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            for worker in workers {
                let _ = worker.join();
            }
        });

        Self {
            port,
            stop,
            captured_bodies,
            unexpected_paths,
            handle: Some(handle),
        }
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    fn chatgpt_base_url(&self) -> String {
        format!("http://127.0.0.1:{}/backend-api/", self.port)
    }

    fn captured_bodies(&self) -> Vec<Value> {
        self.captured_bodies.lock().unwrap().clone()
    }

    fn unexpected_paths(&self) -> Vec<String> {
        self.unexpected_paths.lock().unwrap().clone()
    }
}

impl Drop for LocalResponsesServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_http_connection(
    mut stream: std::net::TcpStream,
    queue: Arc<Mutex<VecDeque<PlannedResponse>>>,
    captured_bodies: Arc<Mutex<Vec<Value>>>,
    unexpected_paths: Arc<Mutex<Vec<String>>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut reader = BufReader::new(stream.try_clone().expect("clone tcp stream"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let mut content_length: usize = 0;
    let mut chunked = false;
    loop {
        let mut header_line = String::new();
        if reader.read_line(&mut header_line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = header_line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            } else if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
        }
    }

    let body_bytes = if chunked {
        let mut out = Vec::new();
        loop {
            let mut size_line = String::new();
            if reader.read_line(&mut size_line).unwrap_or(0) == 0 {
                break;
            }
            let size_hex = size_line.split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(size_hex, 16).unwrap_or(0);
            if size == 0 {
                break;
            }
            let mut buf = vec![0u8; size];
            if reader.read_exact(&mut buf).is_err() {
                break;
            }
            out.extend_from_slice(&buf);
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf);
        }
        out
    } else if content_length > 0 {
        let mut buf = vec![0u8; content_length];
        let _ = reader.read_exact(&mut buf);
        buf
    } else {
        Vec::new()
    };

    let path_only = path.split('?').next().unwrap_or(path);
    if method != "POST" || !path_only.ends_with("/responses") {
        unexpected_paths
            .lock()
            .unwrap()
            .push(format!("{method} {path}"));
        let payload = br#"{"error":{"message":"unexpected path"}}"#;
        let header = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(payload);
        return;
    }

    if let Ok(parsed) = serde_json::from_slice::<Value>(&body_bytes) {
        captured_bodies.lock().unwrap().push(parsed);
    }

    let plan = queue
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| PlannedResponse {
            response_id: "resp_fallback".into(),
            item_id: "msg_fallback".into(),
            text: "fallback-ok".into(),
            hold_gate: None,
        });

    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
    if stream.write_all(headers.as_bytes()).is_err() {
        return;
    }

    let first_events = [
        json!({"type": "response.created", "response": {"id": plan.response_id}}),
        json!({
            "type": "response.output_item.added",
            "item": {
                "type": "message",
                "role": "assistant",
                "id": plan.item_id,
                "content": [{"type": "output_text", "text": ""}],
            },
        }),
        json!({"type": "response.output_text.delta", "delta": plan.text}),
    ];
    for event in &first_events {
        if write_sse_event(&mut stream, event).is_err() {
            return;
        }
    }

    if let Some(gate) = plan.hold_gate {
        gate.wait_timeout(Duration::from_secs(15));
    }

    let final_events = [
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "message",
                "role": "assistant",
                "id": plan.item_id,
                "content": [{"type": "output_text", "text": plan.text}],
            },
        }),
        json!({
            "type": "response.completed",
            "response": {
                "id": plan.response_id,
                "usage": {
                    "input_tokens": 8,
                    "input_tokens_details": null,
                    "output_tokens": 2,
                    "output_tokens_details": null,
                    "total_tokens": 10,
                },
            },
        }),
    ];
    for event in &final_events {
        if write_sse_event(&mut stream, event).is_err() {
            return;
        }
    }
}

fn write_sse_event(stream: &mut std::net::TcpStream, event: &Value) -> std::io::Result<()> {
    let kind = event["type"].as_str().unwrap_or("message");
    let line = format!("event: {kind}\ndata: {event}\n\n");
    stream.write_all(line.as_bytes())?;
    stream.flush()
}

fn resolve_codex_binary() -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("codex");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let candidate = PathBuf::from(home).join(".local/bin/codex");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn wait_for_turn_event(
    client: &mut AppServerClient,
    thread_id: &str,
    turn_id: &str,
    want_completed: bool,
    timeout: Duration,
) -> TurnStatus {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .expect("timed out waiting for turn lifecycle notification");
        let notification = client
            .read_notification(remaining)
            .expect("read notification");
        match parse_turn_notification(&notification).expect("parse turn notification") {
            Some(TurnLifecycleEvent::Started(info))
                if !want_completed && info.thread_id == thread_id && info.turn_id == turn_id =>
            {
                return info.status;
            }
            Some(TurnLifecycleEvent::Completed(info))
                if want_completed && info.thread_id == thread_id && info.turn_id == turn_id =>
            {
                return info.status;
            }
            _ => {}
        }
    }
}

#[test]
#[ignore = "requires installed Codex 0.179.0"]
fn verifies_isolated_real_codex_turn_steer_and_interrupt_sequence() {
    let codex_bin = resolve_codex_binary().expect("installed codex binary not found");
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

    let steer_gate = Gate::new();
    let interrupt_gate = Gate::new();
    let server = LocalResponsesServer::start(vec![
        // Turn 1, request 1: held open so turn 1 stays actively inProgress while we steer it.
        PlannedResponse {
            response_id: "resp_turn1_1".into(),
            item_id: "msg_turn1_1".into(),
            text: "initial-part".into(),
            hold_gate: Some(Arc::clone(&steer_gate)),
        },
        // Turn 1, request 2: Codex re-samples with the steered user input appended.
        PlannedResponse {
            response_id: "resp_turn1_2".into(),
            item_id: "msg_turn1_2".into(),
            text: "steered-done".into(),
            hold_gate: None,
        },
        // Turn 2, request 1: held open so turn 2 stays actively inProgress while we interrupt it.
        PlannedResponse {
            response_id: "resp_turn2_1".into(),
            item_id: "msg_turn2_1".into(),
            text: "interruptible-part".into(),
            hold_gate: Some(Arc::clone(&interrupt_gate)),
        },
    ]);

    let sandbox = TempDir::new("codex-turn-real");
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

    let config_toml = format!(
        r#"
model = "gpt-5.4"
model_provider = "local"
approval_policy = "never"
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

    let mut client = AppServerClient::connect(cmd, config).expect("connect isolated codex");
    assert_eq!(
        fs::canonicalize(&client.initialize_response().codex_home).expect("canonicalize returned"),
        fs::canonicalize(&codex_home).expect("canonicalize expected"),
        "app-server must use isolated CODEX_HOME"
    );

    // 1. Start a thread on the isolated Codex App Server.
    let started_thread = client
        .request_raw("thread/start", Some(json!({"model": "gpt-5.4"})))
        .expect("thread/start");
    let thread_id = started_thread["thread"]["id"]
        .as_str()
        .expect("thread.id")
        .to_owned();
    assert!(!thread_id.is_empty());

    // 2. Idle thread negative guards: both steer and interrupt must fail when no turn is active.
    let idle_steer = steer_turn(
        &mut client,
        &TurnSteerRequest::text(
            TurnTarget::new(&thread_id, "turn-does-not-exist").unwrap(),
            "should fail while idle",
        ),
    )
    .expect_err("steer must fail when no turn is active");
    assert!(
        matches!(idle_steer, TurnControlError::Transport(Error::Rpc(ref rpc)) if rpc.code == -32600),
        "expected -32600 RPC error, got {idle_steer:?}"
    );

    let idle_interrupt = interrupt_turn(
        &mut client,
        &TurnInterruptRequest::new(TurnTarget::new(&thread_id, "turn-does-not-exist").unwrap()),
    )
    .expect_err("interrupt must fail when no turn is active");
    assert!(
        matches!(idle_interrupt, TurnControlError::Transport(Error::Rpc(ref rpc)) if rpc.code == -32600),
        "expected -32600 RPC error, got {idle_interrupt:?}"
    );

    // 3. Turn 1: verify wrong-turn-id rejection and successful turn/steer delivery on an active turn.
    let turn1_resp = client
        .request_raw(
            "turn/start",
            Some(json!({
                "threadId": thread_id,
                "input": [{"type": "text", "text": "start turn one", "text_elements": []}],
            })),
        )
        .expect("turn/start #1");
    let turn1_id = turn1_resp["turn"]["id"]
        .as_str()
        .expect("turn 1 id")
        .to_owned();
    let turn1_started_status = wait_for_turn_event(
        &mut client,
        &thread_id,
        &turn1_id,
        false,
        Duration::from_secs(10),
    );
    assert_eq!(turn1_started_status, TurnStatus::InProgress);

    let wrong_steer = steer_turn(
        &mut client,
        &TurnSteerRequest::text(
            TurnTarget::new(&thread_id, "wrong-turn-id").unwrap(),
            "rejected steer",
        ),
    )
    .expect_err("steer must reject mismatched expectedTurnId");
    assert!(
        matches!(
            wrong_steer,
            TurnControlError::Transport(Error::Rpc(ref rpc))
                if rpc.code == -32600 && rpc.message.contains("expected active turn id")
        ),
        "expected active-turn mismatch error, got {wrong_steer:?}"
    );

    let steer_token = "STEER_DIRECTIVE_TOKEN_0179";
    let steered = steer_turn(
        &mut client,
        &TurnSteerRequest::text(
            TurnTarget::new(&thread_id, &turn1_id).unwrap(),
            steer_token,
        ),
    )
    .expect("steer active turn");
    assert_eq!(steered.thread_id, thread_id);
    assert_eq!(steered.turn_id, turn1_id);

    // Release SSE #1 so Codex processes the queued steering input into request #2 and completes turn 1.
    steer_gate.release();
    let turn1_done_status = wait_for_turn_event(
        &mut client,
        &thread_id,
        &turn1_id,
        true,
        Duration::from_secs(10),
    );
    assert_eq!(turn1_done_status, TurnStatus::Completed);

    let bodies_after_turn1 = server.captured_bodies();
    assert!(
        bodies_after_turn1.len() >= 2,
        "expected a follow-up model request carrying steered input, got {}",
        bodies_after_turn1.len()
    );
    let second_body_json = bodies_after_turn1[1].to_string();
    assert!(
        second_body_json.contains(steer_token),
        "steered input `{steer_token}` was not delivered in follow-up model request: {second_body_json}"
    );

    // 4. Turn 2: verify wrong-turn-id rejection and successful turn/interrupt -> interrupted status.
    let turn2_resp = client
        .request_raw(
            "turn/start",
            Some(json!({
                "threadId": thread_id,
                "input": [{"type": "text", "text": "start turn two", "text_elements": []}],
            })),
        )
        .expect("turn/start #2");
    let turn2_id = turn2_resp["turn"]["id"]
        .as_str()
        .expect("turn 2 id")
        .to_owned();
    let turn2_started_status = wait_for_turn_event(
        &mut client,
        &thread_id,
        &turn2_id,
        false,
        Duration::from_secs(10),
    );
    assert_eq!(turn2_started_status, TurnStatus::InProgress);

    let wrong_interrupt = interrupt_turn(
        &mut client,
        &TurnInterruptRequest::new(TurnTarget::new(&thread_id, "wrong-turn-id").unwrap()),
    )
    .expect_err("interrupt must reject mismatched turnId");
    assert!(
        matches!(
            wrong_interrupt,
            TurnControlError::Transport(Error::Rpc(ref rpc))
                if rpc.code == -32600 && rpc.message.contains("expected active turn id")
        ),
        "expected active-turn mismatch error, got {wrong_interrupt:?}"
    );

    let interrupted = interrupt_turn_and_wait(
        &mut client,
        &TurnInterruptRequest::new(TurnTarget::new(&thread_id, &turn2_id).unwrap()),
        Duration::from_secs(10),
    )
    .expect("interrupt active turn");
    assert_eq!(interrupted.thread_id, thread_id);
    assert_eq!(interrupted.turn_id, turn2_id);
    assert_eq!(interrupted.terminal_status, Some(TurnStatus::Interrupted));
    assert!(interrupted.is_interrupted());

    // Release gate so background HTTP worker thread exits promptly.
    interrupt_gate.release();

    let status = client.shutdown().expect("clean shutdown");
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
