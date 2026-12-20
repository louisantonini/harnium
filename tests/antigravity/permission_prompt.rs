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
                "configOptions": scenario.get("config_options", []),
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
                "configOptions": scenario.get("config_options", [])
            }}
        }})
    elif method == "session/set_config_option":
        cfg_id = params.get("configId")
        val = params.get("value")
        opts = scenario.get("config_options", [])
        for entry in opts:
            if entry.get("id") == cfg_id:
                entry["currentValue"] = val
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{"configOptions": opts}}
        }})
    elif method == "session/prompt":
        sid = params.get("sessionId")
        for upd in scenario.get("pre_updates", []):
            send({{
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {{"sessionId": sid, "update": upd}}
            }})
        perm_reqs = scenario.get("permission_requests", [])
        aborted = False
        for perm in perm_reqs:
            perm_params = {{
                "sessionId": perm.get("session_id", sid),
                "toolCall": perm["tool_call"],
                "options": perm["options"]
            }}
            if "_meta" in perm:
                perm_params["_meta"] = perm["_meta"]
            send({{
                "jsonrpc": "2.0",
                "id": perm["id"],
                "method": "session/request_permission",
                "params": perm_params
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
        for elicit in scenario.get("elicitation_requests", []):
            elicit_params = dict(elicit["params"])
            elicit_params.setdefault("sessionId", sid)
            send({{
                "jsonrpc": "2.0",
                "id": elicit["id"],
                "method": "elicitation/create",
                "params": elicit_params
            }})
            reply_line = sys.stdin.readline()
            if not reply_line:
                log({{"elicitation_reply_eof": True}})
                aborted = True
                break
            reply = json.loads(reply_line)
            log({{"elicitation_reply": reply}})
            if "error" in reply:
                aborted = True
                break
        if aborted:
            sys.exit(0)
        for upd in scenario.get("post_updates", []):
            send({{
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {{"sessionId": sid, "update": upd}}
            }})
        reply_text = scenario.get("reply_text", "completed turn")
        if reply_text is not None:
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
        prompt_result = {{"stopReason": scenario.get("stop_reason", "end_turn")}}
        if "prompt_usage" in scenario:
            prompt_result["usage"] = scenario["prompt_usage"]
        if "prompt_meta" in scenario:
            prompt_result["_meta"] = scenario["prompt_meta"]
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": prompt_result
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
fn bindings_exposes_permission_prompt_truthfully_and_preserves_turn_start() {
    let env = MockEnv::new("caps", json!({}));
    let out = env
        .command()
        .args(["antigravity", "bindings"])
        .stdin(Stdio::null())
        .output()
        .expect("run bindings");
    assert!(
        out.status.success(),
        "bindings failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("parse bindings json");
    let result = &doc["result"];

    let perm_op = &result["interfaces"]["acp"]["acp.permission.prompt"];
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
    assert_eq!(result["interfaces"]["acp"]["acp.turn.prompt"]["command"], "acp turn start");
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

fn sample_config_options() -> Value {
    json!([
        {
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": "gemini-3.1-pro",
            "options": [{"value": "gemini-3.1-pro"}, {"value": "gemini-4-hydrogen"}]
        },
        {
            "id": "thought_level",
            "name": "Thinking Level",
            "category": "thought_level",
            "type": "select",
            "currentValue": "high",
            "options": [{"value": "low"}, {"value": "high"}]
        },
        {
            "id": "mode",
            "name": "Mode",
            "category": "mode",
            "type": "select",
            "currentValue": "default",
            "options": [{"value": "default"}, {"value": "plan"}]
        }
    ])
}

#[test]
fn permission_prompt_preserves_full_fields_chronology_settings_and_redacts_thoughts() {
    let env = MockEnv::new(
        "perm-fidelity",
        json!({
            "session_id": "sess-fid-1",
            "config_options": sample_config_options(),
            "pre_updates": [
                {"sessionUpdate": "usage_update", "used": 5, "size": 1000, "cost": {"amount": 0.002, "currency": "USD"}, "_meta": {"antigravity": {"turnUsage": {"totalTokens": 5}}}},
                {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "SECRET_THOUGHT_DO_NOT_LEAK"}},
                {"sessionUpdate": "tool_call", "toolCallId": "tc-fid-1", "name": "write_file", "status": "in_progress", "kind": "edit", "title": "Write f.txt", "locations": [{"path": "/tmp/f.txt"}], "_meta": {"trace": "tc-pre", "nested": {"apiKey": "SECRET_TC_API_KEY"}}, "custom": {"safe": "keep-pre", "nested": {"thoughtSignature": "SECRET_TC_SIG"}}}
            ],
            "permission_requests": [{
                "id": "perm-fid-1",
                "tool_call": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-fid-1",
                    "name": "write_file",
                    "title": "Write f.txt",
                    "kind": "edit",
                    "status": "pending",
                    "args": {"Path": "/tmp/f.txt", "Content": "ok"},
                    "rawInput": {"Path": "/tmp/f.txt", "Content": "ok"},
                    "rawOutput": {"staged": true},
                    "locations": [{"path": "/tmp/f.txt", "line": 1}],
                    "content": [{"type": "diff", "path": "/tmp/f.txt", "newText": "ok"}],
                    "_meta": {"autoReview": {"approved": false}}
                },
                "options": [
                    {"optionId": "allow-once", "name": "Allow once", "kind": "allow_once", "_meta": {"scope": "once"}},
                    {"optionId": "reject-once", "name": "Reject once", "kind": "reject_once"}
                ],
                "_meta": {"antigravity": {"autoReview": {"trigger": "force_ask"}}}
            }],
            "post_updates": [
                {"sessionUpdate": "tool_call_update", "toolCallId": "tc-fid-1", "name": "write_file", "status": "completed", "kind": "edit", "rawOutput": {"written": true}, "content": [{"type": "diff", "path": "/tmp/f.txt", "newText": "ok"}], "_meta": {"step": "done", "secret": "SECRET_POST_META"}},
                {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "first "}},
                {"sessionUpdate": "usage_update", "used": 18, "size": 1000, "_meta": {"antigravity": {"turnUsage": {"totalTokens": 18}}}}
            ],
            "reply_text": "second",
            "prompt_usage": {"inputTokens": 10, "outputTokens": 8, "thoughtTokens": 4, "totalTokens": 18},
            "prompt_meta": {"turnId": "t-fid-1"}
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
            "--model",
            "gemini-4-hydrogen",
            "--effort",
            "low",
            "--mode",
            "plan",
            "--text",
            "write f.txt",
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

    let req = read_json_line(&mut reader);
    assert_eq!(req["event"], "permission_request");
    assert_eq!(req["meta"]["antigravity"]["autoReview"]["trigger"], "force_ask");
    assert_eq!(req["tool_call"]["name"], "write_file");
    assert_eq!(req["tool_call"]["locations"][0]["line"], 1);
    assert_eq!(req["tool_call"]["content"][0]["type"], "diff");
    assert_eq!(req["tool_call"]["raw_output"]["staged"], true);
    assert_eq!(req["tool_call"]["meta"]["autoReview"]["approved"], false);
    assert_eq!(req["options"][0]["meta"]["scope"], "once");
    assert!(req["options"][1]["meta"].is_null());

    writeln!(
        stdin,
        "{}",
        json!({"request_id": "perm-fid-1", "session_id": "sess-fid-1", "tool_call_id": "tc-fid-1", "decision": "allow_once"})
    )
    .unwrap();
    stdin.flush().unwrap();
    drop(stdin);

    let decided = read_json_line(&mut reader);
    assert_eq!(decided["event"], "permission_decided");
    assert_eq!(decided["option_id"], "allow-once");

    let done = read_json_line(&mut reader);
    assert_eq!(done["event"], "turn_completed");
    assert_eq!(done["text"], "first second");
    assert_eq!(done["settings"], json!({"model": "gemini-4-hydrogen", "thought_level": "low", "mode": "plan"}));
    assert_eq!(done["usage"]["totalTokens"], 18);
    assert_eq!(done["meta"]["turnId"], "t-fid-1");
    assert_eq!(done["omitted"]["agent_thought_chunk"], json!({"omitted": true, "count": 1, "bytes": 26, "reason": "hidden_reasoning"}));

    let updates = done["updates"].as_array().unwrap();
    let kinds: Vec<&str> = updates.iter().map(|u| u["session_update"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        vec![
            "usage_update",
            "agent_thought_chunk",
            "tool_call",
            "tool_call_update",
            "agent_message_chunk",
            "usage_update",
            "agent_message_chunk",
        ]
    );
    assert_eq!(updates[1]["redacted"], true);
    assert_eq!(done["tool_calls"].as_array().unwrap().len(), 2);
    assert_eq!(done["tool_calls"][0]["redacted"], true);
    assert_eq!(
        done["tool_calls"][0]["redacted_fields"],
        json!([
            "_meta.nested.apiKey",
            "custom.nested.thoughtSignature",
            "locations",
            "title"
        ])
    );
    assert_eq!(done["tool_calls"][0]["meta"], json!({"trace": "tc-pre", "nested": {}}));
    assert_eq!(done["tool_calls"][0]["extra"], json!({"custom": {"safe": "keep-pre", "nested": {}}}));
    assert!(done["tool_calls"][0].get("locations").is_none());
    assert!(done["tool_calls"][0].get("title").is_none());
    assert_eq!(done["tool_calls"][1]["redacted"], true);
    assert_eq!(
        done["tool_calls"][1]["redacted_fields"],
        json!(["_meta.secret", "content", "rawOutput"])
    );
    assert_eq!(done["tool_calls"][1]["meta"], json!({"step": "done"}));
    assert!(done["tool_calls"][1].get("raw_output").is_none());
    assert!(done["tool_calls"][1].get("content").is_none());
    assert_eq!(done["usage_updates"].as_array().unwrap().len(), 2);
    let done_str = done.to_string();
    for forbidden in [
        "SECRET_THOUGHT_DO_NOT_LEAK",
        "/tmp/f.txt",
        "Write f.txt",
        "SECRET_TC_API_KEY",
        "SECRET_TC_SIG",
        "SECRET_POST_META",
    ] {
        assert!(!done_str.contains(forbidden), "leaked {forbidden}: {done_str}");
    }

    let (status, stderr) = finish_child(child);
    assert!(status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("SECRET_THOUGHT_DO_NOT_LEAK"));
}

#[test]
fn question_prompt_supports_multiselect_decline_cancel_multiple_turns_and_redacts_thoughts() {
    let env = MockEnv::new(
        "q-fidelity",
        json!({
            "session_id": "sess-q-1",
            "config_options": sample_config_options(),
            "pre_updates": [
                {"sessionUpdate": "usage_update", "used": 4, "size": 1000},
                {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "SECRET_Q_THOUGHT"}},
                {"sessionUpdate": "tool_call", "toolCallId": "tc-q-1", "name": "ask_question", "status": "in_progress"}
            ],
            "elicitation_requests": [
                {
                    "id": "q-req-1",
                    "params": {
                        "toolCallId": "tc-q-1",
                        "elicitationId": "el-1",
                        "mode": "form",
                        "message": "The agent has 2 questions.",
                        "_meta": {"origin": "ask_question"},
                        "requestedSchema": {
                            "type": "object",
                            "properties": {
                                "q1": {"type": "string", "title": "Color", "oneOf": [{"const": "1", "title": "Blue"}, {"const": "2", "title": "Yellow"}]},
                                "q1_other": {"type": "string"},
                                "q2": {"type": "array", "title": "Tags", "items": {"anyOf": [{"const": "1", "title": "Alpha"}, {"const": "2", "title": "Beta"}]}},
                                "q2_other": {"type": "string"}
                            }
                        }
                    }
                },
                {
                    "id": "q-req-2",
                    "params": {
                        "toolCallId": "tc-q-2",
                        "mode": "form",
                        "message": "Decline test",
                        "requestedSchema": {"type": "object", "properties": {"confirm": {"type": "boolean"}}}
                    }
                },
                {
                    "id": "q-req-3",
                    "params": {
                        "elicitationId": "el-url-3",
                        "mode": "url",
                        "message": "Open URL",
                        "url": "https://127.0.0.1:9999/verify"
                    }
                }
            ],
            "post_updates": [
                {"sessionUpdate": "tool_call_update", "toolCallId": "tc-q-1", "name": "ask_question", "status": "completed"},
                {"sessionUpdate": "usage_update", "used": 22, "size": 1000, "_meta": {"antigravity": {"turnUsage": {"totalTokens": 22}}}}
            ],
            "reply_text": "all answered",
            "prompt_usage": {"inputTokens": 12, "outputTokens": 10, "thoughtTokens": 2, "totalTokens": 22},
            "prompt_meta": {"turnId": "t-q-1"}
        }),
    );

    let mut child = env
        .command()
        .args([
            "antigravity",
            "acp",
            "question",
            "prompt",
            "--project",
            env.project_dir.to_str().unwrap(),
            "--model",
            "gemini-4-hydrogen",
            "--effort",
            "low",
            "--mode",
            "plan",
            "--text",
            "ask me",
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

    let q1 = read_json_line(&mut reader);
    assert_eq!(q1["event"], "question");
    assert_eq!(q1["request_id"], "q-req-1");
    assert_eq!(q1["elicitation_id"], "el-1");
    assert_eq!(q1["meta"]["origin"], "ask_question");
    writeln!(
        stdin,
        "{}",
        json!({
            "request_id": "q-req-1",
            "session_id": "sess-q-1",
            "tool_call_id": "tc-q-1",
            "elicitation_id": "el-1",
            "action": "accept",
            "content": {"q1": "2", "q2": ["1", "2"], "q2_other": "Gamma"}
        })
    )
    .unwrap();
    stdin.flush().unwrap();

    let q2 = read_json_line(&mut reader);
    assert_eq!(q2["request_id"], "q-req-2");
    writeln!(
        stdin,
        "{}",
        json!({
            "request_id": "q-req-2",
            "session_id": "sess-q-1",
            "tool_call_id": "tc-q-2",
            "action": "decline"
        })
    )
    .unwrap();
    stdin.flush().unwrap();

    let q3 = read_json_line(&mut reader);
    assert_eq!(q3["request_id"], "q-req-3");
    assert_eq!(q3["mode"], "url");
    assert_eq!(q3["url"], "https://127.0.0.1:9999/verify");
    writeln!(
        stdin,
        "{}",
        json!({
            "request_id": "q-req-3",
            "session_id": "sess-q-1",
            "elicitation_id": "el-url-3",
            "action": "cancel"
        })
    )
    .unwrap();
    stdin.flush().unwrap();
    drop(stdin);

    let done = read_json_line(&mut reader);
    assert_eq!(done["event"], "turn_completed");
    assert_eq!(done["answered"], true);
    assert_eq!(done["answered_count"], 3);
    assert_eq!(done["elicitations"].as_array().unwrap().len(), 3);
    assert_eq!(done["elicitations"][0]["action"], "accept");
    assert_eq!(done["elicitations"][1]["action"], "decline");
    assert_eq!(done["elicitations"][2]["action"], "cancel");
    assert_eq!(done["settings"], json!({"model": "gemini-4-hydrogen", "thought_level": "low", "mode": "plan"}));
    assert_eq!(done["usage"]["totalTokens"], 22);
    assert_eq!(done["meta"]["turnId"], "t-q-1");
    assert_eq!(done["omitted"]["agent_thought_chunk"], json!({"omitted": true, "count": 1, "bytes": 16, "reason": "hidden_reasoning"}));
    assert_eq!(done["tool_calls"].as_array().unwrap().len(), 2);
    assert_eq!(done["usage_updates"].as_array().unwrap().len(), 2);
    assert!(!done.to_string().contains("SECRET_Q_THOUGHT"));

    let (status, stderr) = finish_child(child);
    assert!(status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("SECRET_Q_THOUGHT"));

    let logs = env.read_server_logs();
    let replies: Vec<&Value> = logs.iter().filter_map(|e| e.get("elicitation_reply")).collect();
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["result"]["action"], "accept");
    assert_eq!(replies[0]["result"]["content"]["q2"], json!(["1", "2"]));
    assert_eq!(replies[0]["result"]["content"]["q2_other"], "Gamma");
    assert_eq!(replies[1]["result"], json!({"action": "decline"}));
    assert_eq!(replies[2]["result"], json!({"action": "cancel"}));
}

#[test]
fn question_prompt_negative_guards_fail_closed() {
    // 1. Duplicate request_id on second elicitation/create fails closed with -32601.
    let env_dup = MockEnv::new(
        "q-dup",
        json!({
            "session_id": "sess-qd-1",
            "elicitation_requests": [
                {
                    "id": 10,
                    "params": {
                        "toolCallId": "tc-1",
                        "mode": "form",
                        "requestedSchema": {"type": "object", "properties": {"a": {"type": "string"}}}
                    }
                },
                {
                    "id": 10,
                    "params": {
                        "toolCallId": "tc-2",
                        "mode": "form",
                        "requestedSchema": {"type": "object", "properties": {"b": {"type": "string"}}}
                    }
                }
            ]
        }),
    );
    let mut child = env_dup
        .command()
        .args([
            "antigravity",
            "acp",
            "question",
            "prompt",
            "--project",
            env_dup.project_dir.to_str().unwrap(),
            "--text",
            "dup",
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
    writeln!(
        stdin,
        "{}",
        json!({"request_id": 10, "session_id": "sess-qd-1", "tool_call_id": "tc-1", "content": {"a": "ok"}})
    )
    .unwrap();
    stdin.flush().unwrap();
    drop(stdin);
    let (status, stderr) = finish_child(child);
    assert!(!status.success());
    assert!(stderr.contains("duplicate ACP question request id"), "got: {stderr}");
    let logs = env_dup.read_server_logs();
    let replies: Vec<&Value> = logs.iter().filter_map(|e| e.get("elicitation_reply")).collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[1]["error"]["code"], -32601);

    // 2. Unrelated project rejects --session before session/resume.
    let other_project = TempDir::new("q-other-proj");
    let env_proj = MockEnv::new(
        "q-proj",
        json!({
            "config_options": sample_config_options(),
            "list_sessions": [{"sessionId": "sess-in-other", "cwd": fs::canonicalize(other_project.path()).unwrap().to_str().unwrap()}]
        }),
    );
    let out = env_proj
        .command()
        .args([
            "antigravity",
            "acp",
            "question",
            "prompt",
            "--project",
            env_proj.project_dir.to_str().unwrap(),
            "--session",
            "sess-in-other",
            "--text",
            "hi",
            "--timeout-ms",
            "1000",
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("session not found in requested project"));

    // 3. Invalid --model fails closed before session/prompt.
    let out_bad_model = env_proj
        .command()
        .args([
            "antigravity",
            "acp",
            "question",
            "prompt",
            "--project",
            env_proj.project_dir.to_str().unwrap(),
            "--model",
            "nonexistent-model",
            "--text",
            "hi",
            "--timeout-ms",
            "1000",
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out_bad_model.status.success());
    assert!(
        env_proj
            .read_server_logs()
            .iter()
            .all(|e| e["received"]["method"] != "session/prompt")
    );
}
