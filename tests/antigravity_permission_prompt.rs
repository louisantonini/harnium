//! Synthetic end-to-end CLI tests for `harnctl antigravity acp permission prompt`
//! (`acp.permission.prompt`), exercising the public typed one-time stdin permission
//! interaction backed by `acp_permission_client`.
//!
//! Verification scope: synthetic local Python mock `agy` placed in a disposable temp dir on a
//! sanitized `PATH` with an isolated temp `HOME`. Never invokes the real `agy` or `antigravity`
//! binary, never accesses user accounts or real sessions, never performs automatic grants, and
//! makes no live TUI synchrony claim.

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_harnctl");

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-ag-perm-{prefix}-{}-{n}-{nanos}",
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

/// Disposable isolated environment containing a fake `agy` executable on `PATH`.
struct MockEnv {
    _root: TempDir,
    bin_dir: PathBuf,
    home_dir: PathBuf,
    project_dir: PathBuf,
    log_path: PathBuf,
}

impl MockEnv {
    fn new(prefix: &str, scenario_json: Value) -> Self {
        let root = TempDir::new(prefix);
        let bin_dir = root.path().join("bin");
        let home_dir = root.path().join("home");
        let project_dir = root.path().join("project");
        let log_path = root.path().join("acp_server_log.jsonl");
        let scenario_path = root.path().join("scenario.json");
        fs::create_dir_all(&bin_dir).expect("create bin dir");
        fs::create_dir_all(&home_dir).expect("create home dir");
        fs::create_dir_all(&project_dir).expect("create project dir");
        fs::write(
            &scenario_path,
            serde_json::to_string_pretty(&scenario_json).expect("serialize scenario"),
        )
        .expect("write scenario");

        let agy_path = bin_dir.join("agy");
        let script = format!(
            r#"#!/usr/bin/python3 -u
import json, os, sys

SCENARIO_PATH = {scenario_path:?}
LOG_PATH = {log_path:?}

def log(event):
    with open(LOG_PATH, "a", encoding="utf-8") as fh:
        fh.write(json.dumps(event) + "\n")
        fh.flush()

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

if sys.argv[1:] == ["--version"]:
    print("1.5.31")
    sys.exit(0)

if sys.argv[1:] != ["acp"]:
    sys.stderr.write(f"unexpected mock agy args: {{sys.argv[1:]}}\n")
    sys.exit(2)

with open(SCENARIO_PATH, "r", encoding="utf-8") as fh:
    scenario = json.load(fh)

for raw_line in sys.stdin:
    line = raw_line.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {{}}
    log({{"received": msg}})

    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{"name": "Antigravity ACP Server", "version": "1.5.31"}},
                "agentCapabilities": {{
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
        sid = scenario.get("session_id", "sess-new-1")
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "sessionId": sid,
                "models": {{"currentModelId": "model-1", "availableModels": []}},
                "modes": {{"currentModeId": "default", "availableModes": []}},
                "configOptions": [],
                "_meta": {{}}
            }}
        }})
    elif method == "session/list":
        sessions = scenario.get("list_sessions", [])
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "sessions": sessions,
                "nextCursor": None
            }}
        }})
    elif method == "session/resume":
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "sessionId": params.get("sessionId"),
                "models": {{"currentModelId": "model-1", "availableModels": []}},
                "modes": {{"currentModeId": "default", "availableModes": []}},
                "configOptions": []
            }}
        }})
    elif method == "session/prompt":
        sid = params.get("sessionId")
        perm_reqs = scenario.get("permission_requests", [])
        aborted = False
        for perm in perm_reqs:
            send({{
                "jsonrpc": "2.0",
                "id": perm["id"],
                "method": "session/request_permission",
                "params": {{
                    "sessionId": perm.get("session_id", sid),
                    "toolCall": perm["tool_call"],
                    "options": perm["options"]
                }}
            }})
            reply_line = sys.stdin.readline()
            if not reply_line:
                log({{"permission_reply_eof": True}})
                aborted = True
                break
            reply = json.loads(reply_line)
            log({{"permission_reply": reply}})
            if "error" in reply:
                aborted = True
                break
        if aborted:
            sys.exit(0)
        reply_text = scenario.get("reply_text", "completed turn")
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": sid,
                "update": {{
                    "sessionUpdate": "agent_message_chunk",
                    "content": {{"type": "text", "text": reply_text}}
                }}
            }}
        }})
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{"stopReason": scenario.get("stop_reason", "end_turn")}}
        }})
    else:
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {{"code": -32601, "message": f"unknown method {{method}}"}}
        }})
"#,
            scenario_path = scenario_path.to_str().unwrap(),
            log_path = log_path.to_str().unwrap(),
        );
        fs::write(&agy_path, script).expect("write mock agy");
        let mut perms = fs::metadata(&agy_path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&agy_path, perms).expect("chmod +x mock agy");

        Self {
            _root: root,
            bin_dir,
            home_dir,
            project_dir,
            log_path,
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        let path = format!("{}:/usr/bin:/bin", self.bin_dir.display());
        cmd.env_clear()
            .env("PATH", path)
            .env("HOME", &self.home_dir)
            .env("XDG_CONFIG_HOME", &self.home_dir)
            .current_dir(&self.project_dir);
        cmd
    }

    fn read_server_logs(&self) -> Vec<Value> {
        let Ok(raw) = fs::read_to_string(&self.log_path) else {
            return Vec::new();
        };
        raw.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("valid server log json"))
            .collect()
    }
}

fn default_options() -> Value {
    json!([
        {"optionId": "opt-allow-once", "name": "Allow once", "kind": "allow_once"},
        {"optionId": "opt-allow-always", "name": "Allow always", "kind": "allow_always"},
        {"optionId": "opt-reject-once", "name": "Reject once", "kind": "reject_once"},
        {"optionId": "opt-reject-always", "name": "Reject always", "kind": "reject_always"}
    ])
}

fn read_json_line(reader: &mut BufReader<impl std::io::Read>) -> Value {
    let mut line = String::new();
    let n = reader.read_line(&mut line).expect("read stdout line");
    assert!(n > 0, "expected NDJSON line from harnctl stdout, got EOF");
    serde_json::from_str(line.trim()).expect("valid NDJSON line")
}

fn finish_child(mut child: Child) -> (std::process::ExitStatus, String) {
    let status = child.wait().expect("wait child");
    let mut stderr = String::new();
    if let Some(mut err_pipe) = child.stderr.take() {
        use std::io::Read;
        let _ = err_pipe.read_to_string(&mut stderr);
    }
    (status, stderr)
}

#[test]
fn capabilities_exposes_permission_prompt_truthfully_and_preserves_turn_start() {
    let env = MockEnv::new("caps", json!({}));
    let out = env
        .command()
        .args(["antigravity", "capabilities"])
        .stdin(Stdio::null())
        .output()
        .expect("run capabilities");
    assert!(
        out.status.success(),
        "capabilities failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("parse capabilities json");
    let result = &doc["result"];

    let perm_op = &result["reference"]["acp.permission.prompt"];
    assert_eq!(perm_op["command"], "acp permission prompt");
    assert_eq!(perm_op["implemented"], true);
    assert_eq!(perm_op["implementation"]["id"], "acp");
    assert!(perm_op.get("verified").is_none());
    assert!(perm_op["implementation"].get("test").is_none());
    assert!(perm_op["implementation"].get("tested_version").is_none());
    assert!(perm_op["available"].is_null());
    assert_eq!(perm_op["contract"]["effect"], "intercept");
    assert_eq!(perm_op["contract"]["output"]["mode"], "ndjson");

    // Existing turn start command remains prefixed under acp.
    assert_eq!(result["reference"]["acp.turn.prompt"]["command"], "acp turn start");
    assert_eq!(result["commands"]["acp permission prompt"], "acp.permission.prompt");
    assert_eq!(result["commands"]["acp turn start"], "acp.turn.prompt");
}

#[test]
fn interactive_allow_once_emits_request_then_accepts_bound_stdin_decision() {
    let env = MockEnv::new(
        "allow-once",
        json!({
            "session_id": "sess-allow-1",
            "reply_text": "command executed once",
            "permission_requests": [{
                "id": 77,
                "tool_call": {
                    "toolCallId": "tc-shell-1",
                    "title": "Run ls",
                    "kind": "execute",
                    "status": "pending",
                    "rawInput": {"cmd": "ls"}
                },
                "options": default_options()
            }]
        }),
    );

    let mut child = env
        .command()
        .args([
            "antigravity",
            "acp",
            "permission",
            "prompt",
            "--project",
            env.project_dir.to_str().unwrap(),
            "--text",
            "list files",
            "--timeout-ms",
            "5000",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn harnctl");

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);

    // 1. Wait for emitted permission_request BEFORE writing any decision to stdin.
    let req_event = read_json_line(&mut reader);
    assert_eq!(req_event["event"], "permission_request");
    assert_eq!(req_event["session_id"], "sess-allow-1");
    assert_eq!(req_event["request_id"], 77);
    assert_eq!(req_event["tool_call_id"], "tc-shell-1");
    assert_eq!(req_event["timeout_ms"], 5000);
    assert_eq!(req_event["options"].as_array().unwrap().len(), 4);

    // 2. Write explicit bound stdin decision only after emitted request.
    let decision = json!({
        "request_id": 77,
        "session_id": "sess-allow-1",
        "tool_call_id": "tc-shell-1",
        "decision": "allow_once"
    });
    writeln!(stdin, "{decision}").expect("write decision");
    stdin.flush().expect("flush decision");
    drop(stdin);

    // 3. Observe permission_decided and turn_completed events.
    let decided_event = read_json_line(&mut reader);
    assert_eq!(decided_event["event"], "permission_decided");
    assert_eq!(decided_event["session_id"], "sess-allow-1");
    assert_eq!(decided_event["request_id"], 77);
    assert_eq!(decided_event["tool_call_id"], "tc-shell-1");
    assert_eq!(decided_event["outcome"], "selected");
    assert_eq!(decided_event["option_id"], "opt-allow-once");
    assert_eq!(decided_event["option_kind"], "allow_once");

    let done_event = read_json_line(&mut reader);
    assert_eq!(done_event["event"], "turn_completed");
    assert_eq!(done_event["session_id"], "sess-allow-1");
    assert_eq!(done_event["stop_reason"], "end_turn");
    assert_eq!(done_event["text"], "command executed once");
    assert_eq!(done_event["permission_handled"], true);

    let (status, stderr) = finish_child(child);
    assert!(status.success(), "expected exit 0, stderr: {stderr}");

    let logs = env.read_server_logs();
    let reply = logs
        .iter()
        .find_map(|entry| entry.get("permission_reply"))
        .expect("permission_reply logged");
    assert_eq!(reply["id"], 77);
    assert_eq!(reply["result"]["outcome"]["outcome"], "selected");
    assert_eq!(reply["result"]["outcome"]["optionId"], "opt-allow-once");
}

#[test]
fn interactive_reject_once_and_cancel_and_select_once_with_resumed_session() {
    // Test select_once_option with string request_id + existing --session + workspace filtering.
    let project_canonical = fs::canonicalize(TempDir::new("ws-check").path()).unwrap();
    let env = MockEnv::new(
        "select-once-resume",
        json!({
            "reply_text": "resumed and rejected once",
            "permission_requests": [{
                "id": "perm-str-9",
                "tool_call": {
                    "toolCallId": "tc-write-9",
                    "title": "Edit file"
                },
                "options": default_options()
            }]
        }),
    );
    // Patch scenario to include workspace-scoped session + unrelated workspace session.
    let canonical_project = fs::canonicalize(&env.project_dir).unwrap();
    let scenario_path = env._root.path().join("scenario.json");
    let mut scenario: Value =
        serde_json::from_str(&fs::read_to_string(&scenario_path).unwrap()).unwrap();
    scenario["list_sessions"] = json!([
        {"sessionId": "other-ws-sess", "cwd": project_canonical.to_str().unwrap()},
        {"sessionId": "sess-resumed-9", "cwd": canonical_project.to_str().unwrap()}
    ]);
    fs::write(&scenario_path, serde_json::to_string_pretty(&scenario).unwrap()).unwrap();

    let mut child = env
        .command()
        .args([
            "antigravity",
            "acp",
            "permission",
            "prompt",
            "--project",
            env.project_dir.to_str().unwrap(),
            "--session",
            "sess-resumed-9",
            "--text",
            "edit readme",
            "--timeout-ms",
            "5000",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn harnctl");

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let req_event = read_json_line(&mut reader);
    assert_eq!(req_event["event"], "permission_request");
    assert_eq!(req_event["request_id"], "perm-str-9");
    assert_eq!(req_event["session_id"], "sess-resumed-9");
    assert_eq!(req_event["tool_call_id"], "tc-write-9");

    writeln!(
        stdin,
        "{}",
        json!({
            "request_id": "perm-str-9",
            "session_id": "sess-resumed-9",
            "tool_call_id": "tc-write-9",
            "decision": "select_once_option",
            "option_id": "opt-reject-once"
        })
    )
    .unwrap();
    stdin.flush().unwrap();
    drop(stdin);

    let decided = read_json_line(&mut reader);
    assert_eq!(decided["event"], "permission_decided");
    assert_eq!(decided["option_id"], "opt-reject-once");
    assert_eq!(decided["option_kind"], "reject_once");

    let done = read_json_line(&mut reader);
    assert_eq!(done["event"], "turn_completed");
    assert_eq!(done["session_id"], "sess-resumed-9");
    assert_eq!(done["permission_handled"], true);

    let (status, stderr) = finish_child(child);
    assert!(status.success(), "expected exit 0, stderr: {stderr}");

    // Also verify cancel outcome cleanly.
    let env_cancel = MockEnv::new(
        "cancel",
        json!({
            "session_id": "sess-cancel-1",
            "reply_text": "cancelled tool",
            "permission_requests": [{
                "id": 12,
                "tool_call": {"toolCallId": "tc-cancel-1"},
                "options": default_options()
            }]
        }),
    );
    let mut child = env_cancel
        .command()
        .args([
            "antigravity",
            "acp",
            "permission",
            "prompt",
            "--project",
            env_cancel.project_dir.to_str().unwrap(),
            "--text",
            "cancel test",
            "--timeout-ms",
            "5000",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let _ = read_json_line(&mut reader);
    writeln!(
        stdin,
        "{}",
        json!({
            "request_id": 12,
            "session_id": "sess-cancel-1",
            "tool_call_id": "tc-cancel-1",
            "decision": "cancel"
        })
    )
    .unwrap();
    stdin.flush().unwrap();
    drop(stdin);

    let decided = read_json_line(&mut reader);
    assert_eq!(decided["event"], "permission_decided");
    assert_eq!(decided["outcome"], "cancelled");
    assert!(decided["option_id"].is_null());
    let done = read_json_line(&mut reader);
    assert_eq!(done["event"], "turn_completed");
    let (status, stderr) = finish_child(child);
    assert!(status.success(), "expected exit 0, stderr: {stderr}");
}

#[test]
fn prompt_without_permission_request_completes_without_reading_stdin() {
    let env = MockEnv::new(
        "no-perm",
        json!({
            "session_id": "sess-plain-1",
            "reply_text": "plain answer",
            "permission_requests": []
        }),
    );
    let out = env
        .command()
        .args([
            "antigravity",
            "acp",
            "permission",
            "prompt",
            "--project",
            env.project_dir.to_str().unwrap(),
            "--text",
            "hello",
            "--timeout-ms",
            "1000",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("run no-perm prompt");
    assert!(
        out.status.success(),
        "expected exit 0, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["event"], "turn_completed");
    assert_eq!(lines[0]["session_id"], "sess-plain-1");
    assert_eq!(lines[0]["text"], "plain answer");
    assert_eq!(lines[0]["permission_handled"], false);
}

#[test]
fn premature_stdin_before_emitted_request_fails_closed_with_refusal() {
    let env = MockEnv::new(
        "premature-stdin",
        json!({
            "session_id": "sess-pre-1",
            "permission_requests": [{
                "id": 5,
                "tool_call": {"toolCallId": "tc-pre-1"},
                "options": default_options()
            }]
        }),
    );

    let mut child = env
        .command()
        .args([
            "antigravity",
            "acp",
            "permission",
            "prompt",
            "--project",
            env.project_dir.to_str().unwrap(),
            "--text",
            "pre-seeded attempt",
            "--timeout-ms",
            "3000",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Write decision BEFORE permission_request is ever emitted!
    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "request_id": 5,
                "session_id": "sess-pre-1",
                "tool_call_id": "tc-pre-1",
                "decision": "allow_once"
            })
        )
        .unwrap();
        stdin.flush().unwrap();
    }

    let (status, stderr) = finish_child(child);
    assert!(!status.success(), "premature stdin must fail closed");
    assert!(
        stderr.contains("premature"),
        "expected premature error in stderr, got: {stderr}"
    );

    let logs = env.read_server_logs();
    let reply = logs
        .iter()
        .find_map(|entry| entry.get("permission_reply"))
        .expect("server must receive -32601 refusal");
    assert_eq!(reply["error"]["code"], -32601);
}

#[test]
fn decision_timeout_refuses_request_fail_closed() {
    let env = MockEnv::new(
        "timeout",
        json!({
            "session_id": "sess-to-1",
            "permission_requests": [{
                "id": 88,
                "tool_call": {"toolCallId": "tc-to-1"},
                "options": default_options()
            }]
        }),
    );

    let mut child = env
        .command()
        .args([
            "antigravity",
            "acp",
            "permission",
            "prompt",
            "--project",
            env.project_dir.to_str().unwrap(),
            "--text",
            "timeout test",
            "--timeout-ms",
            "250",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let _keep_stdin_open = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let req_event = read_json_line(&mut reader);
    assert_eq!(req_event["event"], "permission_request");
    assert_eq!(req_event["request_id"], 88);

    // Do NOT write anything to stdin; wait for timeout.
    std::thread::sleep(Duration::from_millis(350));
    let (status, stderr) = finish_child(child);
    assert!(!status.success(), "timeout must fail closed");
    assert!(
        stderr.contains("timed out"),
        "expected timeout error, got: {stderr}"
    );

    let logs = env.read_server_logs();
    let reply = logs
        .iter()
        .find_map(|entry| entry.get("permission_reply"))
        .expect("server must receive -32601 refusal on timeout");
    assert_eq!(reply["error"]["code"], -32601);
}

#[test]
fn mismatches_persistent_choices_eof_and_second_request_all_fail_closed() {
    // 1. Request ID type mismatch ("99" vs 99)
    let cases: &[(&str, Value, &str)] = &[
        (
            "req-id-mismatch",
            json!({"request_id": "99", "session_id": "sess-m-1", "tool_call_id": "tc-m-1", "decision": "allow_once"}),
            "request id mismatch",
        ),
        (
            "sess-id-mismatch",
            json!({"request_id": 99, "session_id": "sess-wrong", "tool_call_id": "tc-m-1", "decision": "allow_once"}),
            "sessionId mismatch",
        ),
        (
            "tool-id-mismatch",
            json!({"request_id": 99, "session_id": "sess-m-1", "tool_call_id": "tc-wrong", "decision": "allow_once"}),
            "toolCallId mismatch",
        ),
        (
            "persistent-decision",
            json!({"request_id": 99, "session_id": "sess-m-1", "tool_call_id": "tc-m-1", "decision": "allow_always"}),
            "persistent decision",
        ),
        (
            "persistent-option-id",
            json!({"request_id": 99, "session_id": "sess-m-1", "tool_call_id": "tc-m-1", "decision": "select_once_option", "option_id": "opt-allow-always"}),
            "persistent ACP permission option",
        ),
    ];

    for (label, bad_decision, expected_err) in cases {
        let env = MockEnv::new(
            label,
            json!({
                "session_id": "sess-m-1",
                "permission_requests": [{
                    "id": 99,
                    "tool_call": {"toolCallId": "tc-m-1"},
                    "options": default_options()
                }]
            }),
        );
        let mut child = env
            .command()
            .args([
                "antigravity",
                "acp",
                "permission",
                "prompt",
                "--project",
                env.project_dir.to_str().unwrap(),
                "--text",
                "mismatch test",
                "--timeout-ms",
                "3000",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        let mut stdin = child.stdin.take().unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let _ = read_json_line(&mut reader);
        writeln!(stdin, "{bad_decision}").unwrap();
        stdin.flush().unwrap();
        drop(stdin);

        let (status, stderr) = finish_child(child);
        assert!(!status.success(), "{label} must fail closed");
        assert!(
            stderr.contains(expected_err),
            "{label}: expected `{expected_err}` in stderr, got: {stderr}"
        );
        let logs = env.read_server_logs();
        let reply = logs
            .iter()
            .find_map(|entry| entry.get("permission_reply"))
            .expect("server must receive -32601 refusal");
        assert_eq!(reply["error"]["code"], -32601, "{label} must refuse with -32601");
    }

    // 2. Second permission request during the same prompt is refused without a second stdin read.
    let env_second = MockEnv::new(
        "second-req",
        json!({
            "session_id": "sess-2nd-1",
            "permission_requests": [
                {
                    "id": 101,
                    "tool_call": {"toolCallId": "tc-first"},
                    "options": default_options()
                },
                {
                    "id": 102,
                    "tool_call": {"toolCallId": "tc-second"},
                    "options": default_options()
                }
            ]
        }),
    );
    let mut child = env_second
        .command()
        .args([
            "antigravity",
            "acp",
            "permission",
            "prompt",
            "--project",
            env_second.project_dir.to_str().unwrap(),
            "--text",
            "two perms",
            "--timeout-ms",
            "3000",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let first = read_json_line(&mut reader);
    assert_eq!(first["request_id"], 101);
    writeln!(
        stdin,
        "{}",
        json!({
            "request_id": 101,
            "session_id": "sess-2nd-1",
            "tool_call_id": "tc-first",
            "decision": "allow_once"
        })
    )
    .unwrap();
    stdin.flush().unwrap();
    drop(stdin);

    let (status, stderr) = finish_child(child);
    assert!(!status.success(), "second permission request must fail closed");
    assert!(
        stderr.contains("one-shot decision was already consumed"),
        "expected one-shot error, got: {stderr}"
    );
    let logs = env_second.read_server_logs();
    let replies: Vec<&Value> = logs
        .iter()
        .filter_map(|entry| entry.get("permission_reply"))
        .collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["id"], 101);
    assert_eq!(replies[0]["result"]["outcome"]["optionId"], "opt-allow-once");
    assert_eq!(replies[1]["id"], 102);
    assert_eq!(replies[1]["error"]["code"], -32601);
}
