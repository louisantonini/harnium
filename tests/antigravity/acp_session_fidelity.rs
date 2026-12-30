//! Integration tests for `session.new`, `session.fork`, `session.resume`,
//! and `session.available-commands` fidelity against a fake `agy` stdio peer.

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
        if case == "no_load_cap":
            caps.pop("load")
        agent_caps = {{"sessionCapabilities": caps}}
        if case != "no_load_cap":
            agent_caps["loadSession"] = True
        if case not in ("no_append_cap", "append_cap_false"):
            agent_caps["_meta"] = {{"antigravity": {{"systemPrompt": {{"append": True}}}}}}
        elif case == "append_cap_false":
            agent_caps["_meta"] = {{"antigravity": {{"systemPrompt": {{"append": False}}}}}}
        send({{
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{"name": "Antigravity ACP Server", "version": "{TARGET_VERSION}"}},
                "agentCapabilities": agent_caps,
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
    elif method == "session/load":
        if case == "rpc_error":
            send({{"jsonrpc": "2.0", "id": msg["id"], "error": {{"code": -32004, "message": "load denied"}}}})
            continue
        sid = params["sessionId"]
        if case == "load_malformed":
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": sid, "update": {{"sessionUpdate": "tool_call", "toolCallId": ""}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id if False else msg["id"], "result": {{"sessionId": sid}}}})
            continue
        if case == "load_foreign_update":
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": "{SESS_OTHER}", "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "FOREIGN"}}}}}}}})
            send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"sessionId": sid}}}})
            continue
        send({{"jsonrpc": "2.0", "method": "telemetry/ping", "params": {{"seq": 1}}}})
        for u in [
            {{"sessionUpdate": "user_message_chunk", "content": {{"type": "text", "text": "HIST_USER"}}}},
            {{"sessionUpdate": "agent_thought_chunk", "messageId": "m-hist", "content": {{"type": "text", "text": "HIST_SECRET_THOUGHT"}}, "thoughtSignature": "HIST_SIG_SECRET"}},
            {{"sessionUpdate": "agent_message_chunk", "messageId": "m-hist", "content": {{"type": "text", "text": "HIST_REPLY"}}}},
            {{"sessionUpdate": "tool_call", "toolCallId": "tc-hist", "name": "read_file", "kind": "read", "status": "completed", "title": "/secret/hist.txt", "rawOutput": "HIST_TOOL_SECRET"}},
            {{"sessionUpdate": "usage_update", "used": 99, "size": 1000}},
            {{"sessionUpdate": "agent_message_chunk", "messageId": "flag-1", "thought": True, "content": {{"type": "text", "text": "HIST_SECRET_THOUGHT_TOP"}}}},
            {{"sessionUpdate": "agent_message_chunk", "messageId": "flag-2", "content": {{"type": "text", "text": "HIST_SECRET_THOUGHT_NESTED", "thought": True}}}},
        ]:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": sid, "update": u, "_meta": {{"trace": "replay", "systemPrompt": "HIST_META_SYS_SECRET"}}}}}})
        payload = full_session_payload(sid, "load")
        payload["_meta"]["systemPrompt"] = "RESP_SYS_SECRET"
        if case == "mismatch_load_id":
            payload["sessionId"] = "{SESS_OTHER}"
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
        res = {{"stopReason": "end_turn"}}
        if case == "mismatch_prompt_id":
            res["sessionId"] = "{SESS_OTHER}"
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": res}})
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

#[test]
fn turn_start_append_system_prompt_works_across_new_resume_and_load_with_strict_guards() {
    let env = FakePeerEnv::new("append-all");
    let proj = proj_str(&env.project);
    let other = proj_str(&env.other_project);

    // 1. session/new with --append-system-prompt
    let _ = env.take_rpcs();
    let new_out = env.run_case(
        "full",
        &[
            "antigravity", "acp", "turn", "start", "--project", proj,
            "--append-system-prompt", "APPEND_NEW", "--text", "hi new",
        ],
    );
    assert!(new_out.status.success(), "{}", String::from_utf8_lossy(&new_out.stderr));
    let new_payload: Value = serde_json::from_slice(&new_out.stdout).unwrap();
    assert_eq!(new_payload["meta"]["controls"], json!(["system-prompt.append"]));
    assert!(new_payload["result"]["resume"].is_null());
    assert!(new_payload["result"]["load"].is_null());
    let rpcs = env.take_rpcs();
    let rpc_new = rpcs.iter().find(|r| r["method"] == "session/new").unwrap();
    assert_eq!(rpc_new["params"]["_meta"]["antigravity"]["systemPrompt"]["append"], "APPEND_NEW");
    let rpc_prompt = rpcs.iter().find(|r| r["method"] == "session/prompt").unwrap();
    assert!(rpc_prompt["params"].get("_meta").is_none());

    // 2. session/resume (--session) with --append-system-prompt
    let res_out = env.run_case(
        "full",
        &[
            "antigravity", "acp", "turn", "start", "--project", proj,
            "--session", SESS_EXISTING, "--append-system-prompt", "APPEND_RESUME", "--text", "hi resume",
        ],
    );
    assert!(res_out.status.success(), "{}", String::from_utf8_lossy(&res_out.stderr));
    let res_payload: Value = serde_json::from_slice(&res_out.stdout).unwrap();
    assert_eq!(
        res_payload["meta"]["controls"],
        json!(["session.resume", "system-prompt.append"])
    );
    assert_eq!(res_payload["result"]["resume"]["session_id"], SESS_EXISTING);
    assert!(res_payload["result"]["load"].is_null());
    let rpcs = env.take_rpcs();
    let rpc_resume = rpcs.iter().find(|r| r["method"] == "session/resume").unwrap();
    assert_eq!(rpc_resume["params"]["_meta"]["antigravity"]["systemPrompt"]["append"], "APPEND_RESUME");
    let rpc_prompt = rpcs.iter().find(|r| r["method"] == "session/prompt").unwrap();
    assert!(rpc_prompt["params"].get("_meta").is_none());

    // 3. session/load (--load-session) without append: replay stays isolated and matches acp session load
    let load_only = env.run_case(
        "full",
        &[
            "antigravity", "acp", "turn", "start", "--project", proj,
            "--load-session", SESS_EXISTING, "--text", "hi load",
        ],
    );
    assert!(load_only.status.success(), "{}", String::from_utf8_lossy(&load_only.stderr));
    let load_only_raw = String::from_utf8_lossy(&load_only.stdout);
    for secret in ["HIST_SECRET_THOUGHT", "HIST_SIG_SECRET", "/secret/hist.txt", "HIST_TOOL_SECRET", "HIST_META_SYS_SECRET", "RESP_SYS_SECRET"] {
        assert!(!load_only_raw.contains(secret), "leaked {secret}");
    }
    let load_only_payload: Value = serde_json::from_slice(&load_only.stdout).unwrap();
    assert_eq!(load_only_payload["meta"]["controls"], json!([]));
    let lo_res = &load_only_payload["result"];
    assert_eq!(lo_res["session_id"], SESS_EXISTING);
    assert!(lo_res["resume"].is_null());
    assert_eq!(lo_res["text"], "OK");
    assert_eq!(lo_res["updates"], 1);
    assert_eq!(lo_res["turn_updates"].as_array().unwrap().len(), 1);
    assert_eq!(lo_res["tool_calls"].as_array().unwrap().len(), 0);
    assert_eq!(lo_res["omitted"]["agent_thought_chunk"]["count"], 0);
    assert!(lo_res["usage_updates"].is_null());
    let load_obj = &lo_res["load"];
    assert_eq!(load_obj["session_id"], SESS_EXISTING);
    assert_eq!(load_obj["project"], proj);
    assert!(load_obj["parent_id"].is_null());
    assert!(load_obj["root_id"].is_null());
    assert_eq!(load_obj["user_text"], "HIST_USER");
    assert_eq!(load_obj["agent_text"], "HIST_REPLY");
    assert_eq!(load_obj["updates"], 7);
    for (index, mid) in [(5, "flag-1"), (6, "flag-2")] {
        let replay = &load_obj["replayed_updates"][index];
        assert_eq!(replay["session_update"], "agent_message_chunk");
        assert_eq!(replay["update"]["sessionUpdate"], "agent_message_chunk");
        assert_eq!(replay["update"]["messageId"], mid);
        assert_eq!(replay["redacted_reason"], "hidden_reasoning");
        assert_eq!(replay["update"]["content"]["redacted"], true);
    }
    assert_eq!(load_obj["ignored_other_notifications"], 1);
    assert_eq!(load_obj["tools"].as_array().unwrap().len(), 1);
    assert_eq!(load_obj["tools"][0]["tool_call_id"], "tc-hist");
    assert_eq!(load_obj["replayed_updates"][1]["redacted_reason"], "hidden_reasoning");
    assert_eq!(load_obj["replayed_updates"][1]["redacted_fields"], json!(["content", "meta.systemPrompt", "thoughtSignature"]));
    assert!(load_obj["response"]["_meta"].get("systemPrompt").is_none());
    assert!(lo_res["session_state"]["meta"].get("systemPrompt").is_none());
    let rpcs = env.take_rpcs();
    assert_eq!(
        rpcs.iter().map(|r| r["method"].as_str().unwrap()).collect::<Vec<_>>(),
        vec!["initialize", "session/list", "session/load", "session/prompt"]
    );
    assert!(rpcs[2]["params"].get("_meta").is_none());
    assert!(rpcs[3]["params"].get("_meta").is_none());

    // 4. session/load (--load-session) WITH --append-system-prompt and --effort on same connection
    let load_append = env.run_case(
        "full",
        &[
            "antigravity", "acp", "turn", "start", "--project", proj,
            "--load-session", SESS_EXISTING, "--effort", "high",
            "--append-system-prompt", "APPEND_LOAD", "--text", "hi load append",
        ],
    );
    assert!(load_append.status.success(), "{}", String::from_utf8_lossy(&load_append.stderr));
    let la_payload: Value = serde_json::from_slice(&load_append.stdout).unwrap();
    assert_eq!(
        la_payload["meta"]["controls"],
        json!(["system-prompt.append", "session.thought-level"])
    );
    let la_res = &la_payload["result"];
    assert_eq!(la_res["settings"], json!({"thought_level": "high"}));
    assert_eq!(la_res["session_state"]["config_options"][1]["currentValue"], "low");
    assert_eq!(la_res["load"]["agent_text"], "HIST_REPLY");
    assert_eq!(la_res["text"], "OK");
    let rpcs = env.take_rpcs();
    assert_eq!(
        rpcs.iter().map(|r| r["method"].as_str().unwrap()).collect::<Vec<_>>(),
        vec!["initialize", "session/list", "session/load", "session/set_config_option", "session/prompt"]
    );
    assert_eq!(rpcs[2]["params"]["_meta"]["antigravity"]["systemPrompt"]["append"], "APPEND_LOAD");
    assert!(rpcs[4]["params"].get("_meta").is_none());

    // 5. Negative cases:
    // 5a. Selector conflict and empty append fail BEFORE spawning agy
    for argv in [
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--session", SESS_EXISTING, "--load-session", SESS_EXISTING, "--text", "hi"],
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--append-system-prompt", "   ", "--text", "hi"],
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--load-session", "", "--text", "hi"],
    ] {
        let bad = env.run_case("full", &argv);
        assert!(!bad.status.success(), "expected failure for {argv:?}");
        assert!(bad.stdout.is_empty());
        assert!(env.take_rpcs().is_empty(), "must not spawn agy for {argv:?}");
    }

    // 5b. Unsupported append capability fails closed across new, resume, and load BEFORE session/prompt
    for cap_case in ["no_append_cap", "append_cap_false"] {
        for selector in [
            vec![],
            vec!["--session", SESS_EXISTING],
            vec!["--load-session", SESS_EXISTING],
        ] {
            let mut argv = vec!["antigravity", "acp", "turn", "start", "--project", proj];
            argv.extend(selector);
            argv.extend(["--append-system-prompt", "APPEND_BLOCKED", "--text", "hi"]);
            let bad = env.run_case(cap_case, &argv);
            assert!(!bad.status.success(), "expected cap failure for {cap_case} {argv:?}");
            assert!(bad.stdout.is_empty());
            let rpcs = env.take_rpcs();
            assert_eq!(
                rpcs.iter().map(|r| r["method"].as_str().unwrap()).collect::<Vec<_>>(),
                vec!["initialize"],
                "unexpected RPCs for {cap_case} {argv:?}: {rpcs:?}"
            );
        }
    }

    // 5c. Unsupported load capability fails closed BEFORE session/load or session/prompt
    let no_load = env.run_case(
        "no_load_cap",
        &["antigravity", "acp", "turn", "start", "--project", proj, "--load-session", SESS_EXISTING, "--text", "hi"],
    );
    assert!(!no_load.status.success());
    assert!(no_load.stdout.is_empty());
    let rpcs = env.take_rpcs();
    assert!(rpcs.iter().all(|r| !matches!(r["method"].as_str(), Some("session/load" | "session/prompt"))));

    // 5d. Wrong project never calls session/load or session/prompt
    let wrong_proj = env.run_case(
        "full",
        &["antigravity", "acp", "turn", "start", "--project", other, "--load-session", SESS_EXISTING, "--text", "hi"],
    );
    assert!(!wrong_proj.status.success());
    assert!(wrong_proj.stdout.is_empty());
    let rpcs = env.take_rpcs();
    assert!(rpcs.iter().all(|r| !matches!(r["method"].as_str(), Some("session/load" | "session/prompt"))));

    // 5e. ID mismatch on session/load update or response, malformed update, or RPC error fails BEFORE session/prompt
    for bad_case in ["load_foreign_update", "mismatch_load_id", "load_malformed", "rpc_error"] {
        let bad = env.run_case(
            bad_case,
            &["antigravity", "acp", "turn", "start", "--project", proj, "--load-session", SESS_EXISTING, "--append-system-prompt", "X", "--text", "hi"],
        );
        assert!(!bad.status.success(), "expected failure for {bad_case}");
        assert!(bad.stdout.is_empty());
        let rpcs = env.take_rpcs();
        assert!(rpcs.iter().all(|r| r["method"] != "session/prompt"), "prompt ran after {bad_case}: {rpcs:?}");
    }

    // 5f. Mismatched sessionId echoed on session/prompt result fails closed
    let bad_prompt = env.run_case(
        "mismatch_prompt_id",
        &["antigravity", "acp", "turn", "start", "--project", proj, "--load-session", SESS_EXISTING, "--text", "hi"],
    );
    assert!(!bad_prompt.status.success());
    assert!(bad_prompt.stdout.is_empty());
    let _ = env.take_rpcs();
}
