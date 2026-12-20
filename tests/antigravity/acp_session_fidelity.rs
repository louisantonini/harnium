//! Integration tests for `acp.session.new`, `acp.session.fork`, `acp.session.resume`,
//! and `acp.session.available-commands` fidelity against a fake `agy` stdio peer.

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const TARGET_VERSION: &str = "1.5.31";
const SESS_NEW: &str = "11111111-1111-4111-8111-111111111111";
const SESS_EXISTING: &str = "22222222-2222-4222-8222-222222222222";
const SESS_OTHER: &str = "33333333-3333-4333-8333-333333333333";
const SESS_FORK: &str = "44444444-4444-4444-8444-444444444444";

struct FakePeerEnv {
    dir: PathBuf,
    bin_dir: PathBuf,
    home: PathBuf,
    project: PathBuf,
    other_project: PathBuf,
    rpc_log: PathBuf,
}

impl FakePeerEnv {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-ag-sess-fidelity-{name}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let bin_dir = dir.join("bin");
        let home = dir.join("home");
        let project = dir.join("project");
        let other_project = dir.join("other");
        let rpc_log = dir.join("rpc_log.jsonl");
        for d in [&bin_dir, &home, &project, &other_project] {
            fs::create_dir_all(d).unwrap();
        }

        let listed = json!([
            {"sessionId": SESS_EXISTING, "cwd": project.to_str().unwrap()},
            {"sessionId": SESS_OTHER, "cwd": other_project.to_str().unwrap()},
        ])
        .to_string();

        let script = format!(
            r#"#!/usr/bin/python3 -u
import json, os, sys

if len(sys.argv) >= 2 and sys.argv[1] == "--version":
    print("{TARGET_VERSION}")
    sys.exit(0)
if len(sys.argv) < 2 or sys.argv[1] != "acp":
    sys.exit(2)

case = os.environ.get("FAKE_CASE", "full")
log_path = {log_path:?}
listed = {listed}

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def full_session_payload(sid, extra_tag):
    return {{
        "sessionId": sid,
        "models": {{
            "currentModelId": "gemini-4-hydrogen-low",
            "availableModels": [
                {{"modelId": "gemini-4-hydrogen-low", "name": "Gemini 4 Hydrogen (Low)", "description": "Fast", "_meta": {{"tier": "h"}}}},
                {{"modelId": "gemini-4-hydrogen-high", "name": "Gemini 4 Hydrogen (High)"}},
            ],
            "catalogNote": "ordered",
        }},
        "modes": {{
            "currentModeId": "default",
            "availableModes": [
                {{"id": "default", "name": "Default", "description": "Ask", "_meta": {{"default": True}}}},
                {{"id": "plan", "name": "Plan", "description": "Plan first"}},
            ],
        }},
        "configOptions": [
            {{
                "id": "model",
                "name": "Model",
                "category": "model",
                "type": "select",
                "currentValue": "gemini-4-hydrogen",
                "options": [
                    {{"value": "gemini-4-hydrogen", "name": "Gemini 4 Hydrogen"}},
                    {{"value": "gemini-3.1-pro", "name": "Gemini 3.1 Pro"}},
                ],
                "_meta": {{"scope": "session"}},
            }},
            {{
                "id": "thought_level",
                "name": "Thinking Level",
                "category": "thought_level",
                "type": "select",
                "currentValue": "low",
                "options": [{{"value": "low", "name": "Low"}}, {{"value": "high", "name": "High"}}],
            }},
            {{
                "id": "mode",
                "name": "Mode",
                "category": "mode",
                "type": "select",
                "currentValue": "default",
                "options": [{{"value": "default", "name": "Default"}}, {{"value": "plan", "name": "Plan"}}],
            }},
        ],
        "_meta": {{"trace": extra_tag, "nested": {{"flag": True}}}},
        "vendorField": {{"origin": extra_tag}},
    }}

def emit_commands(sid):
    cmds = [
        {{"name": "plan", "description": "Plan carefully"}},
        {{
            "name": "search",
            "description": "Search query",
            "input": {{"hint": "<query>", "schemaVersion": 2}},
            "_meta": {{"source": "builtin", "order": 2}},
        }},
        {{"name": "search", "description": "Duplicate name preserved", "input": {{"hint": "<alt>"}}}},
    ]
    if case == "bad_cmd_input":
        cmds = [{{"name": "bad", "description": "Bad input", "input": "not-an-object"}}]
    elif case == "bad_cmd_meta":
        cmds = [{{"name": "bad", "description": "Bad meta", "_meta": ["not-obj"]}}]
    update = {{
        "sessionUpdate": "available_commands_update",
        "availableCommands": cmds,
    }}
    if case != "no_cmd_meta":
        update["_meta"] = {{"catalog": "v1"}}
    params = {{"sessionId": sid, "update": update}}
    if case != "no_cmd_meta":
        params["_meta"] = {{"delivery": "sync"}}
    send({{"jsonrpc": "2.0", "method": "session/update", "params": params}})

for raw in sys.stdin:
    msg = json.loads(raw)
    method = msg.get("method")
    params = msg.get("params") or {{}}
    with open(log_path, "a") as f:
        f.write(json.dumps({{"method": method, "params": params}}) + "\n")

    if method == "initialize":
        caps = {{"list": {{}}, "load": {{}}, "resume": {{}}, "fork": {{}}, "close": {{}}}}
        if case == "no_resume_cap":
            caps.pop("resume")
        send({{
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{"name": "Antigravity ACP Server", "version": "{TARGET_VERSION}"}},
                "agentCapabilities": {{"sessionCapabilities": caps}},
            }},
        }})
    elif method == "session/list":
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"sessions": listed}}}})
    elif method == "session/new":
        if case == "rpc_error":
            send({{"jsonrpc": "2.0", "id": msg["id"], "error": {{"code": -32001, "message": "new rejected"}}}})
            continue
        if case == "minimal":
            send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"sessionId": "{SESS_NEW}"}}}})
            continue
        if case == "bad_meta":
            send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"sessionId": "{SESS_NEW}", "_meta": "bad"}}}})
            continue
        emit_commands("{SESS_NEW}")
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": full_session_payload("{SESS_NEW}", "new")}})
    elif method == "session/fork":
        if case == "rpc_error":
            send({{"jsonrpc": "2.0", "id": msg["id"], "error": {{"code": -32002, "message": "fork denied"}}}})
            continue
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": full_session_payload("{SESS_FORK}", "fork")}})
    elif method == "session/resume":
        if case == "rpc_error":
            send({{"jsonrpc": "2.0", "id": msg["id"], "error": {{"code": -32003, "message": "resume denied"}}}})
            continue
        sid = params["sessionId"]
        payload = full_session_payload(sid, "resume")
        if case == "omit_resume_id":
            payload.pop("sessionId")
        elif case == "mismatch_resume_id":
            payload["sessionId"] = "{SESS_OTHER}"
        emit_commands(sid)
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": payload}})
    elif method == "session/set_config_option":
        sid = params["sessionId"]
        opts = full_session_payload(sid, "cfg")["configOptions"]
        for opt in opts:
            if opt["id"] == params["configId"]:
                opt["currentValue"] = params["value"]
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"configOptions": opts}}}})
    elif method == "session/prompt":
        sid = params["sessionId"]
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": sid,
                "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "OK"}}}},
            }},
        }})
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"stopReason": "end_turn"}}}})
    else:
        send({{"jsonrpc": "2.0", "id": msg["id"], "error": {{"code": -32601, "message": "unknown"}}}})
"#,
            log_path = rpc_log.to_str().unwrap(),
        );

        let fake_agy = bin_dir.join("agy");
        fs::write(&fake_agy, script).unwrap();
        let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&fake_agy, perms).unwrap();

        Self {
            dir,
            bin_dir,
            home,
            project,
            other_project,
            rpc_log,
        }
    }

    fn run_case(&self, case: &str, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_harnctl"));
        cmd.args(args)
            .env_clear()
            .env("PATH", &self.bin_dir)
            .env("HOME", &self.home)
            .env("FAKE_CASE", case);
        cmd.output().unwrap()
    }

    fn take_rpcs(&self) -> Vec<Value> {
        if !self.rpc_log.exists() {
            return Vec::new();
        }
        let raw = fs::read_to_string(&self.rpc_log).unwrap();
        fs::remove_file(&self.rpc_log).unwrap();
        raw.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

impl Drop for FakePeerEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn proj_str(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn assert_full_session_fields(obj: &Value, expected_tag: &str) {
    assert_eq!(obj["model"], "gemini-4-hydrogen-low");
    assert_eq!(obj["mode"], "default");
    assert_eq!(obj["models"]["currentModelId"], "gemini-4-hydrogen-low");
    assert_eq!(obj["models"]["catalogNote"], "ordered");
    assert_eq!(obj["models"]["availableModels"][0]["_meta"]["tier"], "h");
    assert_eq!(obj["models"]["availableModels"][1]["modelId"], "gemini-4-hydrogen-high");
    assert_eq!(obj["modes"]["currentModeId"], "default");
    assert_eq!(obj["modes"]["availableModes"][0]["_meta"]["default"], true);
    assert_eq!(obj["modes"]["availableModes"][1]["id"], "plan");
    assert_eq!(obj["config_options"][0]["id"], "model");
    assert_eq!(obj["config_options"][0]["_meta"]["scope"], "session");
    assert_eq!(obj["config_options"][1]["id"], "thought_level");
    assert_eq!(obj["config_options"][2]["id"], "mode");
    assert_eq!(obj["meta"]["trace"], expected_tag);
    assert_eq!(obj["meta"]["nested"]["flag"], true);
    assert_eq!(obj["extra"]["vendorField"]["origin"], expected_tag);
}

#[test]
fn session_new_and_fork_preserve_native_fields_metadata_and_errors() {
    let env = FakePeerEnv::new("new_fork");
    let proj = proj_str(&env.project);
    let other = proj_str(&env.other_project);

    // Full session/new response
    let out = env.run_case("full", &["antigravity", "acp", "session", "new", "--project", proj]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let res = &serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"];
    assert_eq!(res["session_id"], SESS_NEW);
    assert_eq!(res["project"], proj);
    assert_full_session_fields(res, "new");

    // Minimal session/new response sets optional fields to null cleanly
    let min_out = env.run_case("minimal", &["antigravity", "acp", "session", "new", "--project", proj]);
    assert!(min_out.status.success(), "{}", String::from_utf8_lossy(&min_out.stderr));
    let min_res = &serde_json::from_slice::<Value>(&min_out.stdout).unwrap()["result"];
    assert_eq!(min_res["session_id"], SESS_NEW);
    for k in ["model", "mode", "models", "modes", "config_options", "meta", "extra"] {
        assert!(min_res[k].is_null(), "expected null for {k}: {min_res}");
    }

    // Upstream RPC error and malformed _meta fail closed
    for (case, needle) in [("rpc_error", "new rejected"), ("bad_meta", "_meta")] {
        let bad = env.run_case(case, &["antigravity", "acp", "session", "new", "--project", proj]);
        assert!(!bad.status.success());
        assert!(bad.stdout.is_empty());
        assert!(String::from_utf8_lossy(&bad.stderr).contains(needle));
    }

    // Full session/fork response
    let fork_out = env.run_case(
        "full",
        &["antigravity", "acp", "session", "fork", "--project", proj, "--session", SESS_EXISTING],
    );
    assert!(fork_out.status.success(), "{}", String::from_utf8_lossy(&fork_out.stderr));
    let fork_res = &serde_json::from_slice::<Value>(&fork_out.stdout).unwrap()["result"];
    assert_eq!(fork_res["session_id"], SESS_FORK);
    assert_eq!(fork_res["parent_id"], SESS_EXISTING);
    assert_eq!(fork_res["project"], proj);
    assert_full_session_fields(fork_res, "fork");

    // Unrelated project and upstream fork RPC error fail closed
    let _ = env.take_rpcs();
    let wrong_proj = env.run_case(
        "full",
        &["antigravity", "acp", "session", "fork", "--project", other, "--session", SESS_EXISTING],
    );
    assert!(!wrong_proj.status.success());
    assert!(wrong_proj.stdout.is_empty());
    let rpcs = env.take_rpcs();
    assert!(rpcs.iter().all(|r| r["method"] != "session/fork"));

    let rpc_err = env.run_case(
        "rpc_error",
        &["antigravity", "acp", "session", "fork", "--project", proj, "--session", SESS_EXISTING],
    );
    assert!(!rpc_err.status.success());
    assert!(rpc_err.stdout.is_empty());
    assert!(String::from_utf8_lossy(&rpc_err.stderr).contains("fork denied"));
}

#[test]
fn session_resume_on_turn_start_preserves_response_and_guards() {
    let env = FakePeerEnv::new("resume");
    let proj = proj_str(&env.project);
    let other = proj_str(&env.other_project);

    // Fresh turn without --session has resume=null
    let fresh = env.run_case(
        "full",
        &["antigravity", "acp", "turn", "start", "--project", proj, "--text", "hi"],
    );
    assert!(fresh.status.success(), "{}", String::from_utf8_lossy(&fresh.stderr));
    let fresh_res = &serde_json::from_slice::<Value>(&fresh.stdout).unwrap()["result"];
    assert_eq!(fresh_res["session_id"], SESS_NEW);
    assert!(fresh_res["resume"].is_null());

    // Resumed turn with --effort override preserves unoverridden resume response + echoed_session_id
    let resumed = env.run_case(
        "full",
        &[
            "antigravity", "acp", "turn", "start", "--project", proj,
            "--session", SESS_EXISTING, "--effort", "high", "--text", "hi",
        ],
    );
    assert!(resumed.status.success(), "{}", String::from_utf8_lossy(&resumed.stderr));
    let res = &serde_json::from_slice::<Value>(&resumed.stdout).unwrap()["result"];
    assert_eq!(res["session_id"], SESS_EXISTING);
    assert_eq!(res["settings"], json!({"thought_level": "high"}));
    assert_eq!(res["resume"]["session_id"], SESS_EXISTING);
    assert_eq!(res["resume"]["echoed_session_id"], SESS_EXISTING);
    assert_eq!(res["resume"]["project"], proj);
    assert_full_session_fields(&res["resume"], "resume");
    assert_eq!(res["resume"]["config_options"][1]["currentValue"], "low");

    // session/resume omitting sessionId preserves echoed_session_id=null
    let omitted = env.run_case(
        "omit_resume_id",
        &["antigravity", "acp", "turn", "start", "--project", proj, "--session", SESS_EXISTING, "--text", "hi"],
    );
    assert!(omitted.status.success(), "{}", String::from_utf8_lossy(&omitted.stderr));
    let omitted_res = &serde_json::from_slice::<Value>(&omitted.stdout).unwrap()["result"];
    assert_eq!(omitted_res["resume"]["session_id"], SESS_EXISTING);
    assert!(omitted_res["resume"]["echoed_session_id"].is_null());

    // Mismatched sessionId in session/resume response fails closed
    let mismatch = env.run_case(
        "mismatch_resume_id",
        &["antigravity", "acp", "turn", "start", "--project", proj, "--session", SESS_EXISTING, "--text", "hi"],
    );
    assert!(!mismatch.status.success());
    assert!(mismatch.stdout.is_empty());

    // Unrelated project never sends session/resume; RPC error propagates
    let _ = env.take_rpcs();
    let wrong_proj = env.run_case(
        "full",
        &["antigravity", "acp", "turn", "start", "--project", other, "--session", SESS_EXISTING, "--text", "hi"],
    );
    assert!(!wrong_proj.status.success());
    assert!(wrong_proj.stdout.is_empty());
    let rpcs = env.take_rpcs();
    assert!(rpcs.iter().all(|r| r["method"] != "session/resume"));

    let rpc_err = env.run_case(
        "rpc_error",
        &["antigravity", "acp", "turn", "start", "--project", proj, "--session", SESS_EXISTING, "--text", "hi"],
    );
    assert!(!rpc_err.status.success());
    assert!(rpc_err.stdout.is_empty());
    assert!(String::from_utf8_lossy(&rpc_err.stderr).contains("resume denied"));
}

#[test]
fn available_commands_preserves_inputs_metadata_order_and_session_resume_scope() {
    let env = FakePeerEnv::new("commands");
    let proj = proj_str(&env.project);
    let other = proj_str(&env.other_project);

    // 1. Default (session/new) preserves inputs, _meta, ordering, multiplicity, and session state.
    let _ = env.take_rpcs();
    let out = env.run_case("full", &["antigravity", "acp", "session", "commands", "--project", proj]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let res = &serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"];
    assert_eq!(res["session_id"], SESS_NEW);
    assert_eq!(res["echoed_session_id"], SESS_NEW);
    assert_eq!(res["project"], proj);
    assert_eq!(res["source"], "session/new");
    assert_full_session_fields(res, "new");
    assert_eq!(res["commands_meta"]["catalog"], "v1");
    assert_eq!(res["notification_meta"]["delivery"], "sync");
    assert_eq!(res["commands"].as_array().unwrap().len(), 3);
    assert_eq!(res["commands"][0], json!({"name": "plan", "description": "Plan carefully"}));
    assert_eq!(
        res["commands"][1],
        json!({
            "name": "search",
            "description": "Search query",
            "input": {"hint": "<query>", "schemaVersion": 2},
            "_meta": {"source": "builtin", "order": 2}
        })
    );
    assert_eq!(res["commands"][2]["name"], "search");
    assert_eq!(res["commands"][2]["input"]["hint"], "<alt>");
    let rpcs = env.take_rpcs();
    assert!(rpcs.iter().any(|r| r["method"] == "session/new"));

    // 2. Existing --session uses session/resume (never session/new) and preserves omitted sessionId.
    let resumed_out = env.run_case(
        "omit_resume_id",
        &["antigravity", "acp", "session", "commands", "--project", proj, "--session", SESS_EXISTING],
    );
    assert!(resumed_out.status.success(), "{}", String::from_utf8_lossy(&resumed_out.stderr));
    let resumed_res = &serde_json::from_slice::<Value>(&resumed_out.stdout).unwrap()["result"];
    assert_eq!(resumed_res["session_id"], SESS_EXISTING);
    assert!(resumed_res["echoed_session_id"].is_null());
    assert_eq!(resumed_res["source"], "session/resume");
    assert_full_session_fields(resumed_res, "resume");
    assert_eq!(resumed_res["commands"].as_array().unwrap().len(), 3);
    let rpcs = env.take_rpcs();
    assert!(rpcs.iter().any(|r| r["method"] == "session/resume"));
    assert!(rpcs.iter().all(|r| r["method"] != "session/new"));

    // 3. Negative cases: unrelated project, missing resume cap, bad command input/_meta, --parent.
    let _ = env.take_rpcs();
    let wrong_proj = env.run_case(
        "full",
        &["antigravity", "acp", "session", "commands", "--project", other, "--session", SESS_EXISTING],
    );
    assert!(!wrong_proj.status.success());
    assert!(wrong_proj.stdout.is_empty());
    let rpcs = env.take_rpcs();
    assert!(rpcs.iter().all(|r| r["method"] != "session/resume"));

    for (case, extra) in [
        ("no_resume_cap", vec!["--session", SESS_EXISTING]),
        ("bad_cmd_input", vec![]),
        ("bad_cmd_meta", vec![]),
        ("full", vec!["--parent", SESS_EXISTING, "--session", SESS_EXISTING]),
    ] {
        let mut args = vec!["antigravity", "acp", "session", "commands", "--project", proj];
        args.extend(extra);
        let bad = env.run_case(case, &args);
        assert!(!bad.status.success(), "expected failure for {case}");
        assert!(bad.stdout.is_empty());
    }
}
