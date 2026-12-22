use super::support::interfaces::app_server;
use app_server::{
    AppServerClient, CODEX_REQUIREMENT, ClientInfo, Config, Error, InitializeCapabilities,
    RequestId, RpcRequest, RpcResponse, codex_stdio_command,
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

struct EchoRequest {
    value: String,
}

struct EchoResponse {
    echoed: String,
}

impl RpcResponse for EchoResponse {
    fn from_json(value: Value) -> Result<Self, Error> {
        let echoed = value
            .get("echoed")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::InvalidMessage("missing echoed string".into()))?
            .to_string();
        Ok(Self { echoed })
    }
}

impl RpcRequest for EchoRequest {
    type Response = EchoResponse;
    const METHOD: &'static str = "test/echo";

    fn params(&self) -> Option<Value> {
        Some(json!({ "value": self.value }))
    }
}

struct ThreadListRequest {
    limit: Option<u32>,
}

struct ThreadListResponse {
    data: Vec<Value>,
    next_cursor: Option<String>,
    backwards_cursor: Option<String>,
}

impl RpcResponse for ThreadListResponse {
    fn from_json(value: Value) -> Result<Self, Error> {
        let obj = value
            .as_object()
            .ok_or_else(|| Error::InvalidMessage("thread/list result must be an object".into()))?;
        let data = obj
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::InvalidMessage("thread/list result missing `data` array".into()))?
            .clone();
        let next_cursor = obj
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let backwards_cursor = obj
            .get("backwardsCursor")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        Ok(Self {
            data,
            next_cursor,
            backwards_cursor,
        })
    }
}

impl RpcRequest for ThreadListRequest {
    type Response = ThreadListResponse;
    const METHOD: &'static str = "thread/list";

    fn params(&self) -> Option<Value> {
        let mut map = serde_json::Map::new();
        if let Some(limit) = self.limit {
            map.insert("limit".to_string(), Value::from(limit));
        }
        Some(Value::Object(map))
    }
}

#[test]
fn handshake_typed_requests_notifications_and_clean_shutdown() {
    let script = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

init = json.loads(sys.stdin.readline())
assert "jsonrpc" not in init, init
assert init["id"] == 1
assert init["method"] == "initialize"
assert init["params"]["clientInfo"]["name"] == "harnctl-test"
assert init["params"]["capabilities"]["experimentalApi"] is False
send({
    "id": init["id"],
    "result": {
        "userAgent": "codex-mock/0.179.0",
        "codexHome": "/tmp/mock-codex-home",
        "platformFamily": "unix",
        "platformOs": "macos",
    },
})

initialized = json.loads(sys.stdin.readline())
assert initialized == {"method": "initialized"}, initialized

for raw in sys.stdin:
    msg = json.loads(raw)
    if msg["method"] == "test/echo":
        # Interleave notifications and a stale response id before the real reply.
        send({"method": "notice/a", "params": {"n": 1}})
        send({"id": 9999, "result": {"stale": True}})
        send({"method": "notice/b", "params": {"n": 2}})
        send({"id": msg["id"], "result": {"echoed": msg["params"]["value"]}})
    elif msg["method"] == "test/fail":
        send({
            "id": msg["id"],
            "error": {"code": -32602, "message": "bad params", "data": {"field": "x"}},
        })
"#;

    let config = Config {
        client_info: ClientInfo::new("harnctl-test", "0.1.0"),
        capabilities: Some(InitializeCapabilities::default()),
        max_notifications: 1,
        ..Config::default()
    };

    let mut client =
        AppServerClient::connect(mock_python_command(script), config).expect("connect mock server");
    assert_eq!(
        client.initialize_response().user_agent,
        "codex-mock/0.179.0"
    );
    assert_eq!(
        client.initialize_response().codex_home,
        "/tmp/mock-codex-home"
    );

    let first = client
        .call(&EchoRequest {
            value: "hello".to_string(),
        })
        .expect("first typed call");
    assert_eq!(first.echoed, "hello");

    let notifications = client.drain_notifications();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].method, "notice/b");

    let second = client
        .call(&EchoRequest {
            value: "world".to_string(),
        })
        .expect("second typed call");
    assert_eq!(second.echoed, "world");

    let err = client
        .request_raw("test/fail", None)
        .expect_err("expected RPC error");
    match err {
        Error::Rpc(rpc) => {
            assert_eq!(rpc.code, -32602);
            assert_eq!(rpc.message, "bad params");
            assert_eq!(rpc.data, Some(json!({ "field": "x" })));
        }
        other => panic!("expected Error::Rpc, got {other:?}"),
    }

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success(), "expected exit 0, got {status}");
}

#[test]
fn fails_closed_on_server_request_and_sends_rejection() {
    let dir = TempDir::new("srv-req");
    let record_path = dir.path().join("rejection.json");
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
send({{
    "id": 77,
    "method": "item/commandExecution/requestApproval",
    "params": {{"command": "echo hi"}},
}})

rejection = json.loads(sys.stdin.readline())
with open({record:?}, "w") as f:
    json.dump(rejection, f)
"#,
        record = record_path.to_str().unwrap()
    );

    let mut client = AppServerClient::connect(mock_python_command(&script), Config::default())
        .expect("connect mock server");
    let err = client
        .request_raw("thread/list", Some(json!({})))
        .expect_err("server request must fail closed");
    match err {
        Error::ServerRequest { id, method, params } => {
            assert_eq!(id, RequestId::Integer(77));
            assert_eq!(method, "item/commandExecution/requestApproval");
            assert_eq!(params, Some(json!({ "command": "echo hi" })));
        }
        other => panic!("expected Error::ServerRequest, got {other:?}"),
    }

    let status = client.shutdown().expect("clean shutdown");
    assert!(status.success());

    let recorded: Value =
        serde_json::from_str(&fs::read_to_string(&record_path).expect("read recorded rejection"))
            .expect("parse recorded rejection");
    assert_eq!(recorded["id"], json!(77));
    assert_eq!(recorded["error"]["code"], json!(-32601));
}

#[test]
fn enforces_request_timeout() {
    // Avoid starting Python under the short handshake deadline.
    let mut server = Command::new("/bin/sh");
    server.env_clear().args(["-c", r#"
        read -r init
        echo '{"id":1,"result":{"userAgent":"codex-mock/0.179.0","codexHome":"/tmp/mock","platformFamily":"unix","platformOs":"macos"}}'
        read -r initialized
        read -r request
        exec /bin/sleep 5
    "#]);

    let config = Config {
        timeout: Duration::from_millis(500),
        shutdown_timeout: Duration::from_millis(150),
        ..Config::default()
    };

    let mut client = AppServerClient::connect(server, config).expect("connect mock server");
    let err = client
        .request_raw("slow/method", None)
        .expect_err("expected timeout");
    assert!(
        matches!(err, Error::Timeout { ref method, .. } if method == "slow/method"),
        "expected Timeout, got {err:?}"
    );
    // Child is still sleeping so shutdown escalates and reaps without hanging.
    let shutdown_err = client.shutdown().expect_err("expected shutdown timeout");
    assert!(matches!(shutdown_err, Error::ShutdownTimeout { .. }));
}

#[test]
fn enforces_frame_size_limit() {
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
send({"id": req["id"], "result": {"blob": "x" * 2048}})
"#;

    let config = Config {
        max_line_bytes: 512,
        ..Config::default()
    };

    let mut client =
        AppServerClient::connect(mock_python_command(script), config).expect("connect mock server");
    let err = client
        .request_raw("big/frame", None)
        .expect_err("expected FrameTooLarge");
    assert!(matches!(err, Error::FrameTooLarge { limit: 512 }));
    let _ = client.shutdown();
}

#[test]
fn enforces_skipped_message_limit() {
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
_ = sys.stdin.readline()
for i in range(10):
    send({"method": "spam/event", "params": {"i": i}})
"#;

    let config = Config {
        max_skipped_messages: 3,
        ..Config::default()
    };

    let mut client =
        AppServerClient::connect(mock_python_command(script), config).expect("connect mock server");
    let err = client
        .request_raw("chatty/method", None)
        .expect_err("expected SkippedMessageLimit");
    assert!(matches!(err, Error::SkippedMessageLimit { limit: 3, .. }));
    let _ = client.shutdown();
}

#[test]
fn reports_unexpected_eof_when_child_exits_mid_request() {
    let script = r#"
import json, sys

init = json.loads(sys.stdin.readline())
sys.stdout.write(json.dumps({
    "id": init["id"],
    "result": {
        "userAgent": "codex-mock/0.179.0",
        "codexHome": "/tmp/mock",
        "platformFamily": "unix",
        "platformOs": "macos",
    },
}) + "\n")
sys.stdout.flush()
_ = sys.stdin.readline()
_ = sys.stdin.readline()
sys.exit(0)
"#;

    let mut client = AppServerClient::connect(mock_python_command(script), Config::default())
        .expect("connect mock server");
    let err = client
        .request_raw("abrupt/method", None)
        .expect_err("expected UnexpectedEof");
    assert!(matches!(
        err,
        Error::UnexpectedEof { ref method } if method == "abrupt/method"
    ));
    let status = client.shutdown().expect("reap exited child");
    assert!(status.success());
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

#[test]
#[ignore = "requires installed Codex 0.179.0"]
fn verifies_isolated_real_codex_thread_list() {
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
    let parsed = super::support::parse_version(&version).expect("parse codex version");
    assert!(
        crate::compatibility::allows(CODEX_REQUIREMENT, &parsed),
        "expected codex matching {CODEX_REQUIREMENT}, got `{}`",
        version.trim()
    );

    let sandbox = TempDir::new("codex-rpc");
    let home_dir = sandbox.path().join("home");
    let codex_home = sandbox.path().join("codex-home");
    let project_dir = sandbox.path().join("project");
    let tmp_dir = sandbox.path().join("tmp");
    for d in [&home_dir, &codex_home, &project_dir, &tmp_dir] {
        fs::create_dir_all(d).expect("create sandbox subdir");
    }

    let mut cmd = codex_stdio_command(&codex_bin);
    cmd.env_clear()
        .env("PATH", &sanitized_path)
        .env("HOME", &home_dir)
        .env("CODEX_HOME", &codex_home)
        .env("TMPDIR", &tmp_dir)
        .current_dir(&project_dir);

    let config = Config {
        timeout: Duration::from_secs(10),
        shutdown_timeout: Duration::from_secs(5),
        ..Config::default()
    };

    let mut client = AppServerClient::connect(cmd, config).expect("connect isolated codex");
    assert!(client.child_id() > 0);
    let init = client.initialize_response();
    assert!(!init.user_agent.is_empty());
    assert_eq!(init.platform_family, "unix");
    assert_eq!(
        fs::canonicalize(&init.codex_home).expect("canonicalize returned codexHome"),
        fs::canonicalize(&codex_home).expect("canonicalize isolated codexHome"),
        "app-server must use isolated CODEX_HOME"
    );

    let threads = client
        .call(&ThreadListRequest { limit: Some(10) })
        .expect("thread/list against isolated codex");
    assert!(
        threads.data.is_empty(),
        "isolated empty CODEX_HOME should return no threads"
    );
    assert!(threads.next_cursor.is_none());
    assert!(threads.backwards_cursor.is_none());

    let status = client
        .shutdown()
        .expect("clean shutdown of codex app-server");
    assert!(
        status.success(),
        "expected codex app-server clean exit, got {status}"
    );
}

#[test]
fn neutral_workdirs_are_private_independent_and_removed_on_drop() {
    use std::os::unix::fs::PermissionsExt;

    let first = app_server::NeutralWorkdir::new().unwrap();
    let second = app_server::NeutralWorkdir::new().unwrap();
    let path = first.path().to_owned();
    assert_ne!(path, second.path());
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    assert!(fs::read_dir(&path).unwrap().next().is_none());
    drop(first);
    assert!(!path.try_exists().unwrap());
    assert!(second.path().is_dir());
}
