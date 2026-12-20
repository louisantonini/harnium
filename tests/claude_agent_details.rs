use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};
use tungstenite::{Message, accept};

fn temp_dir(prefix: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(format!("/tmp/{prefix}-{}-{n}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn write_fake_claude(dir: &Path, version: &str) {
    let script = dir.join("claude");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version} (Claude Code)'; exit 0; fi\nexit 99\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
}

fn harnctl_bin() -> &'static str {
    env!("CARGO_BIN_EXE_harnctl")
}

fn run_harnctl(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(harnctl_bin())
        .arg("claude")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", dir)
        .env("HOME", dir)
        .env("TMPDIR", dir)
        .env("CLAUDE_CONFIG_DIR", dir)
        .output()
        .unwrap()
}

fn spawn_mock_inspector<F>(
    socket_path: &Path,
    revision: &str,
    pid: u64,
    handler: F,
) -> thread::JoinHandle<Vec<Value>>
where
    F: Fn(&Value) -> Value + Send + 'static,
{
    let listener = UnixListener::bind(socket_path).unwrap();
    let rev = revision.to_owned();
    thread::spawn(move || {
        let mut received_inputs = Vec::new();
        let Ok((stream, _)) = listener.accept() else {
            return received_inputs;
        };
        let Ok(mut ws) = accept(stream) else {
            return received_inputs;
        };
        while let Ok(msg) = ws.read() {
            if msg.is_close() {
                break;
            }
            let Ok(text) = msg.to_text() else {
                continue;
            };
            let req: Value = serde_json::from_str(text).unwrap();
            let id = req["id"].clone();
            let method = req["method"].as_str().unwrap_or("");
            let reply = match method {
                "Runtime.evaluate" => {
                    let expr = req["params"]["expression"].as_str().unwrap_or("");
                    if expr.contains("HARNCTL_CLAUDE_REVISION") {
                        json!({"id": id, "result": {"result": {"value": {"revision": rev, "pid": pid}}}})
                    } else {
                        json!({"id": id, "result": {"result": {"objectId": "listener-1"}}})
                    }
                }
                "Runtime.getProperties" => {
                    let oid = req["params"]["objectId"].as_str().unwrap_or("");
                    let target = if oid == "listener-1" {
                        "terminal-1"
                    } else {
                        "renderer-1"
                    };
                    json!({"id": id, "result": {"internalProperties": [{"name": "boundThis", "value": {"objectId": target}}]}})
                }
                "Runtime.callFunctionOn" => {
                    let oid = req["params"]["objectId"].as_str().unwrap_or("");
                    if oid == "terminal-1" {
                        json!({"id": id, "result": {"result": {"objectId": "oninput-1"}}})
                    } else {
                        let input = req["params"]["arguments"][0]["value"].clone();
                        received_inputs.push(input.clone());
                        let val = handler(&input);
                        json!({"id": id, "result": {"result": {"value": val}}})
                    }
                }
                _ => json!({"id": id, "error": {"message": "unexpected method"}}),
            };
            if ws.send(Message::text(reply.to_string())).is_err() {
                break;
            }
        }
        received_inputs
    })
}

fn sample_empty() -> Value {
    json!({
        "running": 0,
        "total": 0,
        "matched": 0,
        "counts": {
            "running": 0,
            "completed": 0,
            "failed": 0,
            "stopped": 0,
            "other": 0
        },
        "agents": []
    })
}

fn sample_populated() -> Value {
    json!({
        "running": 1,
        "total": 2,
        "matched": 2,
        "counts": {
            "running": 1,
            "completed": 1,
            "failed": 0,
            "stopped": 0,
            "other": 0
        },
        "agents": [
            {
                "id": "a001",
                "agent_id": "a001",
                "task_type": "local_agent",
                "agent_type": "Explore",
                "status": "completed",
                "active": false,
                "background": true,
                "idle": false,
                "notified": true,
                "retrieved": false,
                "finalizing": false,
                "tool_use_id": "toolu_1",
                "owner_agent_id": "owner-uuid-1",
                "parent_agent_id": null,
                "spawn_depth": 1,
                "model": "claude-opus-5-5",
                "started_at_ms": 1700000000000_i64,
                "ended_at_ms": 1700000001200_i64,
                "duration_ms": 1200,
                "tool_use_count": 2,
                "token_count": 420
            },
            {
                "id": "a002",
                "agent_id": "a002",
                "task_type": "local_agent",
                "agent_type": "general-purpose",
                "status": "running",
                "active": true,
                "background": true,
                "idle": false,
                "notified": false,
                "retrieved": false,
                "finalizing": null,
                "tool_use_id": "toolu_2",
                "owner_agent_id": "owner-uuid-1",
                "parent_agent_id": "a001",
                "spawn_depth": 2,
                "model": "claude-haiku-4-5",
                "started_at_ms": 1700000002000_i64,
                "ended_at_ms": null,
                "duration_ms": null,
                "tool_use_count": 0,
                "token_count": 0
            }
        ]
    })
}

#[test]
fn capabilities_exposes_subagents_details_and_gates_version() {
    let dir = temp_dir("harnctl-agents-caps");
    write_fake_claude(&dir, "2.1.332");
    let out = run_harnctl(&dir, &["capabilities"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    let entry = &payload["result"]["reference"]["subagents.details"];
    assert_eq!(entry["implemented"], true);
    assert_eq!(entry["verified"], true);
    assert_eq!(entry["available"], Value::Null);
    assert_eq!(entry["command"], "runtime inspect subagents.details");
    assert_eq!(entry["contract"]["effect"], "read");
    let inputs = entry["contract"]["inputs"].as_array().unwrap();
    let socket = inputs.iter().find(|i| i["name"] == "socket").unwrap();
    assert_eq!(socket["required"], true);
    let id = inputs.iter().find(|i| i["name"] == "id").unwrap();
    assert_eq!(id["required"], false);
    let status = inputs.iter().find(|i| i["name"] == "status").unwrap();
    assert_eq!(status["required"], false);
    assert!(
        status["choices"]
            .as_array()
            .unwrap()
            .contains(&json!("completed"))
    );

    write_fake_claude(&dir, "2.1.999");
    let mismatched = run_harnctl(&dir, &["capabilities"]);
    assert!(mismatched.status.success());
    let mismatched_payload: Value = serde_json::from_slice(&mismatched.stdout).unwrap();
    assert_eq!(mismatched_payload["result"]["version_match"], false);
    assert_eq!(
        mismatched_payload["result"]["reference"]["subagents.details"]["verified"],
        false
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inspect_empty_and_filtered_via_mock_socket() {
    let dir = temp_dir("harnctl-agents-ok");
    write_fake_claude(&dir, "2.1.332");

    // Empty state
    let sock_empty = dir.join("empty.sock");
    let server = spawn_mock_inspector(&sock_empty, "2.1.332", 4242, |_| sample_empty());
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "subagents.details",
            "--socket",
            sock_empty.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let inputs = server.join().unwrap();
    assert_eq!(inputs, vec![json!({"id": null, "status": null})]);
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        body["meta"],
        json!({
            "harness": "claude",
            "capability": "subagents.details",
            "implementation": "inspector",
            "outcome": "observed"
        })
    );
    assert_eq!(body["result"], sample_empty());

    // Populated with filters forwarded to inspector
    let sock_pop = dir.join("pop.sock");
    let server = spawn_mock_inspector(&sock_pop, "2.1.332", 4242, |_| sample_populated());
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "subagents.details",
            "--socket",
            sock_pop.to_str().unwrap(),
            "--id",
            "a001",
            "--status",
            "completed",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let inputs = server.join().unwrap();
    assert_eq!(inputs, vec![json!({"id": "a001", "status": "completed"})]);
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["result"]["total"], 2);
    assert_eq!(body["result"]["counts"]["completed"], 1);
    assert_eq!(body["result"]["agents"][0]["id"], "a001");
    assert_eq!(body["result"]["agents"][1]["parent_agent_id"], "a001");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fails_closed_on_ambiguous_state_bad_shape_socket_identity_and_bad_inputs() {
    let dir = temp_dir("harnctl-agents-fail");
    write_fake_claude(&dir, "2.1.332");

    // 1. Ambiguous runtime state error from inspector
    let sock_ambig = dir.join("ambig.sock");
    let server = spawn_mock_inspector(
        &sock_ambig,
        "2.1.332",
        4242,
        |_| json!({"error": "ambiguous or missing interactive session state"}),
    );
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "subagents.details",
            "--socket",
            sock_ambig.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("ambiguous or missing interactive session state")
    );
    let _ = server.join().unwrap();

    // 2. Unexpected response shape fails closed
    let sock_shape = dir.join("shape.sock");
    let server = spawn_mock_inspector(
        &sock_shape,
        "2.1.332",
        4242,
        |_| json!({"running": 1, "agents": []}),
    );
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "subagents.details",
            "--socket",
            sock_shape.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unexpected response shape"));
    let _ = server.join().unwrap();

    // 3. Wrong launch revision on socket fails closed
    let sock_rev = dir.join("rev.sock");
    let server = spawn_mock_inspector(&sock_rev, "2.1.000", 4242, |_| sample_empty());
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "subagents.details",
            "--socket",
            sock_rev.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("launch revision"));
    let _ = server.join().unwrap();

    // 4. Malformed --id fails closed before calling inspector
    let sock_id = dir.join("id.sock");
    let server = spawn_mock_inspector(&sock_id, "2.1.332", 4242, |_| sample_empty());
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "subagents.details",
            "--socket",
            sock_id.to_str().unwrap(),
            "--id",
            "bad/id with space",
        ],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid subagent id"));
    let received = server.join().unwrap();
    assert!(received.is_empty());

    // 5. Non-private socket directory permissions (0755) fail closed
    let open_dir = dir.join("open");
    fs::create_dir(&open_dir).unwrap();
    fs::set_permissions(&open_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let open_sock = open_dir.join("open.sock");
    let _listener = UnixListener::bind(&open_sock).unwrap();
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "subagents.details",
            "--socket",
            open_sock.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("0700"));

    // 6. Missing socket fails closed
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "subagents.details",
            "--socket",
            dir.join("missing.sock").to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn js_extractor_enforces_privacy_stable_ids_and_ambiguous_runtime_guards() {
    let script_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/harnesses/claude/capabilities/conversation/agent_details.js");
    let js_source = fs::read_to_string(&script_path).unwrap();

    let harness = format!(
        r#"
const assert = require("node:assert/strict");
const fn = ({js_source});

function makeRenderer(store, extraNode) {{
    const root = {{
        memoizedProps: {{ session: {{}}, messageQueue: {{}}, store }},
        child: extraNode || null,
        sibling: null,
    }};
    return {{ container: {{ current: root }} }};
}}

// 1. Empty state + non-agent tasks ignored
{{
    const store = {{
        getState: () => ({{
            runningSubagents: 0,
            tasks: {{
                bash_1: {{ id: "bash_1", type: "local_bash", status: "running" }},
            }},
        }}),
    }};
    const res = fn.call(makeRenderer(store), {{ id: null, status: null }});
    assert.deepEqual(res, {{
        running: 0,
        total: 0,
        matched: 0,
        counts: {{ running: 0, completed: 0, failed: 0, stopped: 0, other: 0 }},
        agents: [],
    }});
}}

// 2. Privacy redaction, stable IDs, lifecycle counts, deterministic sort, and filters
{{
    const store = {{
        getState: () => ({{
            runningSubagents: 1,
            tasks: {{
                z_agent: {{
                    id: "z_agent",
                    agentId: "z_agent",
                    type: "local_agent",
                    agentType: "Explore",
                    status: "running",
                    description: "SECRET_DESC_DO_NOT_LEAK",
                    prompt: "SECRET_PROMPT_DO_NOT_LEAK",
                    outputFile: "/tmp/SECRET_TRANSCRIPT_PATH.jsonl",
                    toolUseId: "toolu_z",
                    ownerAgentId: "owner-1",
                    parentAgentId: null,
                    spawnDepth: 1,
                    model: "claude-opus-5-5",
                    isBackgrounded: true,
                    isIdle: false,
                    notified: false,
                    retrieved: false,
                    finalizing: false,
                    startTime: 1000,
                    pendingMessages: ["SECRET_PENDING_MSG"],
                    progress: {{
                        toolUseCount: 3,
                        tokenCount: 150,
                        lastActivity: "SECRET_ACTIVITY",
                        recentActivities: ["SECRET_RECENT"],
                    }},
                    selectedAgent: {{ getSystemPrompt: () => "SECRET_SYS_PROMPT" }},
                }},
                a_agent: {{
                    id: "a_agent",
                    agentId: "a_agent",
                    type: "local_agent",
                    agentType: "general-purpose",
                    status: "completed",
                    prompt: "SECRET_PROMPT_2",
                    toolUseId: "toolu_a",
                    ownerAgentId: "owner-1",
                    parentAgentId: "z_agent",
                    spawnDepth: 2,
                    model: "claude-haiku-4-5",
                    isBackgrounded: false,
                    isIdle: false,
                    notified: true,
                    retrieved: true,
                    finalizing: false,
                    startTime: 1000,
                    endTime: 2500,
                    result: {{ content: "SECRET_RESULT_CONTENT" }},
                    terminal: {{ summary: "SECRET_TERMINAL_SUMMARY" }},
                    progress: {{ toolUseCount: 1, tokenCount: 80 }},
                }},
                f_agent: {{
                    id: "f_agent",
                    agentId: "f_agent",
                    type: "local_agent",
                    status: "failed",
                    startTime: 2000,
                    endTime: 2100,
                }},
                k_agent: {{
                    id: "k_agent",
                    agentId: "k_agent",
                    type: "local_agent",
                    status: "killed",
                }},
            }},
        }}),
    }};
    const res = fn.call(makeRenderer(store), {{}});
    assert.equal(res.running, 1);
    assert.equal(res.total, 4);
    assert.equal(res.matched, 4);
    assert.deepEqual(res.counts, {{ running: 1, completed: 1, failed: 1, stopped: 1, other: 0 }});
    assert.deepEqual(res.agents.map(a => a.id), ["a_agent", "f_agent", "k_agent", "z_agent"]);
    assert.equal(res.agents[0].duration_ms, 1500);
    assert.equal(res.agents[0].active, false);
    assert.equal(res.agents[3].active, true);
    assert.equal(res.agents[3].duration_ms, null);
    assert.equal(res.agents[3].tool_use_count, 3);
    assert.equal(res.agents[3].token_count, 150);

    const serialized = JSON.stringify(res);
    for (const secret of [
        "SECRET_DESC_DO_NOT_LEAK",
        "SECRET_PROMPT_DO_NOT_LEAK",
        "SECRET_PROMPT_2",
        "SECRET_TRANSCRIPT_PATH",
        "SECRET_PENDING_MSG",
        "SECRET_ACTIVITY",
        "SECRET_RECENT",
        "SECRET_SYS_PROMPT",
        "SECRET_RESULT_CONTENT",
        "SECRET_TERMINAL_SUMMARY",
    ]) {{
        assert.equal(serialized.includes(secret), false, "leaked " + secret);
    }}

    // Filter by stable id
    const byId = fn.call(makeRenderer(store), {{ id: "a_agent" }});
    assert.equal(byId.total, 4);
    assert.equal(byId.matched, 1);
    assert.equal(byId.agents[0].id, "a_agent");

    // Filter by missing id returns empty agents without failing
    const missing = fn.call(makeRenderer(store), {{ id: "nonexistent" }});
    assert.equal(missing.total, 4);
    assert.equal(missing.matched, 0);
    assert.deepEqual(missing.agents, []);

    // Filter by status
    const byStatus = fn.call(makeRenderer(store), {{ status: "failed" }});
    assert.equal(byStatus.matched, 1);
    assert.equal(byStatus.agents[0].id, "f_agent");
}}

// 3. Ambiguous store in fiber tree fails closed
{{
    const store1 = {{ getState: () => ({{ runningSubagents: 0, tasks: {{}} }}) }};
    const store2 = {{ getState: () => ({{ runningSubagents: 0, tasks: {{}} }}) }};
    const extra = {{ memoizedProps: {{ session: {{}}, messageQueue: {{}}, store: store2 }}, child: null, sibling: null }};
    const res = fn.call(makeRenderer(store1, extra), {{}});
    assert.equal(res.error, "ambiguous or missing interactive session state");
}}

// 4. Missing store fails closed
{{
    const res = fn.call({{ container: {{ current: {{ memoizedProps: {{}}, child: null, sibling: null }} }} }}, {{}});
    assert.equal(res.error, "ambiguous or missing interactive session state");
}}

// 5. Mismatched task map key fails closed
{{
    const store = {{
        getState: () => ({{
            runningSubagents: 1,
            tasks: {{
                wrong_key: {{ id: "real_id", agentId: "real_id", type: "local_agent", status: "running" }},
            }},
        }}),
    }};
    const res = fn.call(makeRenderer(store), {{}});
    assert.equal(res.error, "mismatched subagent task key in runtime state");
}}

// 6. Duplicate agentId across distinct task entries fails closed
{{
    const store = {{
        getState: () => ({{
            runningSubagents: 2,
            tasks: {{
                t1: {{ id: "t1", agentId: "dup_agent", type: "local_agent", status: "running" }},
                t2: {{ id: "t2", agentId: "dup_agent", type: "local_agent", status: "running" }},
            }},
        }}),
    }};
    const res = fn.call(makeRenderer(store), {{}});
    assert.equal(res.error, "duplicate subagent identity in runtime state");
}}

// 7. Inconsistent timestamps (endTime < startTime) fails closed
{{
    const store = {{
        getState: () => ({{
            runningSubagents: 0,
            tasks: {{
                t1: {{ id: "t1", agentId: "t1", type: "local_agent", status: "completed", startTime: 2000, endTime: 1000 }},
            }},
        }}),
    }};
    const res = fn.call(makeRenderer(store), {{}});
    assert.equal(res.error, "inconsistent subagent lifecycle timestamps");
}}

// 8. Throwing getState() fails closed
{{
    const store = {{ getState: () => {{ throw new Error("boom"); }} }};
    const res = fn.call(makeRenderer(store), {{}});
    assert.equal(res.error, "unable to read interactive subagent state");
}}

// 9. Invalid tasks array fails closed
{{
    const store = {{ getState: () => ({{ runningSubagents: 0, tasks: [] }}) }};
    const res = fn.call(makeRenderer(store), {{}});
    assert.equal(res.error, "invalid interactive subagent state");
}}

console.log("js_extractor_ok");
"#
    );

    let out = Command::new("node")
        .arg("-e")
        .arg(&harness)
        .output()
        .expect("node must be available to run agent_details.js unit tests");
    assert!(
        out.status.success(),
        "node failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("js_extractor_ok"));
}
