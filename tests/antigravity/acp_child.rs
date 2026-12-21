//! Integration tests for verified ACP child targeting (`load`, `resume`, `prompt`, `fork`)
//! using a synthetic fake `agy` stdio peer and disposable brain/project fixtures.

use super::support::bindings::acp_fork::{
    AcpForkWrapper, ForkError, SessionForkRequest,
};
use super::support::bindings::acp_session::WorkspaceFilter;
use super::support::interfaces::acp::Config;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TARGET_VERSION: &str = "1.5.31";
const ROOT_ID: &str = "11111111-1111-4111-8111-111111111111";
const CHILD_ID: &str = "22222222-2222-4222-8222-222222222222";
const GRANDCHILD_ID: &str = "33333333-3333-4333-8333-333333333333";
const OTHER_ROOT_ID: &str = "44444444-4444-4444-8444-444444444444";
const FORK_ID: &str = "55555555-5555-4555-8555-555555555555";

struct FakeAgyEnv {
    dir: PathBuf,
    bin_dir: PathBuf,
    home: PathBuf,
    brain: PathBuf,
    other_home: PathBuf,
    other_brain: PathBuf,
    project: PathBuf,
    other_project: PathBuf,
    rpc_log: PathBuf,
}

impl FakeAgyEnv {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-ag-acp-child-{name}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let bin_dir = dir.join("bin");
        let home = dir.join("home");
        let brain = home.join(".gemini").join("antigravity-cli").join("brain");
        let other_home = dir.join("other_home");
        let other_brain = other_home
            .join(".gemini")
            .join("antigravity-cli")
            .join("brain");
        let project = dir.join("project");
        let other_project = dir.join("other");
        let rpc_log = dir.join("rpc_log.jsonl");
        for d in [
            &bin_dir,
            &brain,
            &other_brain,
            &project,
            &other_project,
        ] {
            fs::create_dir_all(d).unwrap();
        }

        let listed_sessions_json = json!([
            {"sessionId": ROOT_ID, "cwd": project.to_str().unwrap()},
            {"sessionId": OTHER_ROOT_ID, "cwd": other_project.to_str().unwrap()},
        ])
        .to_string();
        let fake_agy = bin_dir.join("agy");
        let script = format!(
            r#"#!/usr/bin/python3 -u
import json, os, sys

if len(sys.argv) >= 2 and sys.argv[1] == "--version":
    print("{TARGET_VERSION}")
    sys.exit(0)

if len(sys.argv) < 2 or sys.argv[1] != "acp":
    sys.exit(2)

log_path = {log_path:?}
listed = {listed}

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    params = msg.get("params") or {{}}
    with open(log_path, "a") as f:
        f.write(json.dumps({{
            "method": method,
            "sessionId": params.get("sessionId"),
            "cwd": params.get("cwd"),
            "home": os.environ.get("HOME"),
            "meta": params.get("_meta"),
        }}) + "\n")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{"name": "Antigravity ACP Server", "version": "{TARGET_VERSION}"}},
                "agentCapabilities": {{
                    "loadSession": True,
                    "sessionCapabilities": {{
                        "list": {{}}, "load": {{}}, "resume": {{}}, "fork": {{}}, "close": {{}}
                    }},
                    "_meta": {{
                        "antigravity": {{
                            "systemPrompt": {{"append": True}}
                        }}
                    }}
                }}
            }}
        }})
    elif method == "session/list":
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"sessions": listed}}}})
    elif method == "session/load":
        sid = params["sessionId"]
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": sid,
                "update": {{
                    "sessionUpdate": "agent_message_chunk",
                    "content": {{"type": "text", "text": f"replayed:{{sid}}"}}
                }}
            }}
        }})
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{}}}})
    elif method == "session/resume":
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"sessionId": params["sessionId"], "configOptions": []}}}})
    elif method == "session/prompt":
        sid = params["sessionId"]
        prompt_text = params["prompt"][0]["text"]
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": sid,
                "update": {{
                    "sessionUpdate": "agent_message_chunk",
                    "content": {{"type": "text", "text": f"ack:{{sid}}:{{prompt_text}}"}}
                }}
            }}
        }})
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"stopReason": "end_turn"}}}})
    elif method == "session/fork":
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"sessionId": "{FORK_ID}"}}}})
    else:
        send({{"jsonrpc": "2.0", "id": msg["id"], "error": {{"code": -32601, "message": "unknown"}}}})
"#,
            log_path = rpc_log.to_str().unwrap(),
            listed = listed_sessions_json,
        );
        fs::write(&fake_agy, script).unwrap();
        let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&fake_agy, perms).unwrap();

        Self {
            dir,
            bin_dir,
            home,
            brain,
            other_home,
            other_brain,
            project,
            other_project,
            rpc_log,
        }
    }

    fn write_descriptor_in(&self, brain: &Path, parent: &str, child: &str, uris: Value) {
        let dir = brain
            .join(parent)
            .join(".system_generated")
            .join("subagents");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(format!("{child}.json")),
            json!({
                "conversationId": child,
                "state": "SUBAGENT_STATE_ALIVE",
                "spawnStepIndex": 1,
                "workspaceUris": uris,
            })
            .to_string(),
        )
        .unwrap();
    }

    fn write_descriptor(&self, parent: &str, child: &str, uris: Value) {
        self.write_descriptor_in(&self.brain, parent, child, uris);
    }

    fn write_transcript_in(&self, brain: &Path, session: &str, lines: &[Value]) {
        let dir = brain
            .join(session)
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&dir).unwrap();
        let body = lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(
            dir.join("transcript.jsonl"),
            if body.is_empty() {
                body
            } else {
                format!("{body}\n")
            },
        )
        .unwrap();
    }

    fn write_transcript(&self, session: &str, lines: &[Value]) {
        self.write_transcript_in(&self.brain, session, lines);
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with_home(Some(&self.home), args)
    }

    fn run_with_home(&self, home: Option<&Path>, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_harnctl"));
        cmd.args(args).env_clear().env("PATH", &self.bin_dir);
        if let Some(h) = home {
            cmd.env("HOME", h);
        }
        cmd.output().unwrap()
    }

    fn take_rpc_log(&self) -> Vec<Value> {
        if !self.rpc_log.exists() {
            return Vec::new();
        }
        let raw = fs::read_to_string(&self.rpc_log).unwrap();
        fs::remove_file(&self.rpc_log).unwrap();
        raw.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

impl Drop for FakeAgyEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn completed_step(idx: u64) -> Value {
    json!({
        "step_index": idx,
        "type": "PLANNER_RESPONSE",
        "status": "DONE",
        "source": "MODEL",
        "created_at": "2026-12-20T00:00:00Z",
        "model": "gemini-4-hydrogen",
    })
}

fn file_uri(path: &Path) -> String {
    format!("file://{}", path.to_str().unwrap())
}

#[test]
fn verified_child_and_grandchild_succeed_for_load_resume_prompt_fork_and_reject_unsafe_targets() {
    let env = FakeAgyEnv::new("cli");
    let proj_uri = file_uri(&env.project);
    let other_uri = file_uri(&env.other_project);
    let uris = json!([proj_uri, "file:///private/var/empty"]);

    env.write_descriptor(ROOT_ID, CHILD_ID, uris.clone());
    env.write_transcript(CHILD_ID, &[completed_step(0)]);
    env.write_descriptor(CHILD_ID, GRANDCHILD_ID, uris.clone());
    env.write_transcript(GRANDCHILD_ID, &[completed_step(0)]);
    env.write_descriptor(OTHER_ROOT_ID, "66666666-6666-4666-8666-666666666666", json!([other_uri]));
    env.write_transcript("66666666-6666-4666-8666-666666666666", &[completed_step(0)]);

    let proj = env.project.to_str().unwrap();
    let other = env.other_project.to_str().unwrap();
    let brain = env.brain.to_str().unwrap();

    // 1. Completed direct child succeeds for load, resume+prompt, and fork without --brain.
    let load_out = env.run(&[
        "antigravity", "acp", "session", "load", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID,
    ]);
    assert!(load_out.status.success(), "{}", String::from_utf8_lossy(&load_out.stderr));
    let load_json: Value = serde_json::from_slice(&load_out.stdout).unwrap();
    assert_eq!(load_json["result"]["session_id"], CHILD_ID);
    assert_eq!(load_json["result"]["agent_text"], format!("replayed:{CHILD_ID}"));
    let rpcs = env.take_rpc_log();
    assert!(rpcs.iter().all(|r| r["home"] == env.home.to_str().unwrap()));

    let prompt_out = env.run(&[
        "antigravity", "acp", "turn", "start", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID, "--text", "hello child",
    ]);
    assert!(prompt_out.status.success(), "{}", String::from_utf8_lossy(&prompt_out.stderr));
    let prompt_json: Value = serde_json::from_slice(&prompt_out.stdout).unwrap();
    assert_eq!(prompt_json["result"]["session_id"], CHILD_ID);
    assert_eq!(prompt_json["result"]["text"], format!("ack:{CHILD_ID}:hello child"));
    let _ = env.take_rpc_log();

    let load_prompt_out = env.run(&[
        "antigravity", "acp", "turn", "start", "--project", proj, "--parent", ROOT_ID, "--load-session", CHILD_ID, "--append-system-prompt", "CHILD_APPEND", "--text", "hello loaded child",
    ]);
    assert!(load_prompt_out.status.success(), "{}", String::from_utf8_lossy(&load_prompt_out.stderr));
    let lp_json: Value = serde_json::from_slice(&load_prompt_out.stdout).unwrap();
    assert_eq!(lp_json["result"]["session_id"], CHILD_ID);
    assert_eq!(lp_json["result"]["text"], format!("ack:{CHILD_ID}:hello loaded child"));
    assert_eq!(lp_json["result"]["load"]["session_id"], CHILD_ID);
    assert_eq!(lp_json["result"]["load"]["parent_id"], ROOT_ID);
    assert_eq!(lp_json["result"]["load"]["root_id"], ROOT_ID);
    assert_eq!(lp_json["result"]["load"]["agent_text"], format!("replayed:{CHILD_ID}"));
    let rpcs = env.take_rpc_log();
    let load_rpc = rpcs.iter().find(|r| r["method"] == "session/load").unwrap();
    assert_eq!(load_rpc["meta"]["antigravity"]["systemPrompt"]["append"], "CHILD_APPEND");
    let prompt_rpc = rpcs.iter().find(|r| r["method"] == "session/prompt").unwrap();
    assert!(prompt_rpc["meta"].is_null());

    let fork_out = env.run(&[
        "antigravity", "acp", "session", "fork", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID,
    ]);
    assert!(fork_out.status.success(), "{}", String::from_utf8_lossy(&fork_out.stderr));
    let fork_json: Value = serde_json::from_slice(&fork_out.stdout).unwrap();
    assert_eq!(fork_json["result"]["session_id"], FORK_ID);
    assert_eq!(fork_json["result"]["parent_id"], CHILD_ID);
    let _ = env.take_rpc_log();

    // 2. Completed grandchild succeeds with direct parent (CHILD_ID).
    let gc_load = env.run(&[
        "antigravity", "acp", "session", "load", "--project", proj, "--parent", CHILD_ID, "--session", GRANDCHILD_ID,
    ]);
    assert!(gc_load.status.success(), "{}", String::from_utf8_lossy(&gc_load.stderr));
    let _ = env.take_rpc_log();

    // 3. Fail-closed checks BEFORE any child load/resume/prompt/fork RPC.
    let proj_symlink = env.dir.join("proj_link");
    symlink(&env.project, &proj_symlink).unwrap();
    let other_brain = env.other_brain.to_str().unwrap();

    let bad_cases: Vec<Vec<&str>> = vec![
        // Missing --parent
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--session", CHILD_ID],
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--session", CHILD_ID, "--text", "x"],
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--load-session", CHILD_ID, "--text", "x"],
        vec!["antigravity", "acp", "session", "fork", "--project", proj, "--session", CHILD_ID],
        // --parent without --session
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--parent", ROOT_ID],
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--parent", ROOT_ID, "--text", "x"],
        // Unsupported --brain override (even pointing to same or different profile)
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--brain", brain, "--parent", ROOT_ID, "--session", CHILD_ID],
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--brain", other_brain, "--parent", ROOT_ID, "--session", CHILD_ID],
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--brain", brain, "--parent", ROOT_ID, "--session", CHILD_ID, "--text", "x"],
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--brain", brain, "--parent", ROOT_ID, "--load-session", CHILD_ID, "--text", "x"],
        vec!["antigravity", "acp", "session", "fork", "--project", proj, "--brain", other_brain, "--parent", ROOT_ID, "--session", CHILD_ID],
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--brain", brain, "--session", CHILD_ID],
        // Wrong project + parent
        vec!["antigravity", "acp", "session", "load", "--project", other, "--parent", ROOT_ID, "--session", CHILD_ID],
        vec!["antigravity", "acp", "turn", "start", "--project", other, "--parent", ROOT_ID, "--session", CHILD_ID, "--text", "x"],
        vec!["antigravity", "acp", "turn", "start", "--project", other, "--parent", ROOT_ID, "--load-session", CHILD_ID, "--text", "x"],
        vec!["antigravity", "acp", "session", "fork", "--project", other, "--parent", ROOT_ID, "--session", CHILD_ID],
        // Unrelated project child targeted under --project proj
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--parent", OTHER_ROOT_ID, "--session", "66666666-6666-4666-8666-666666666666"],
        // Mismatched parent (skipping CHILD_ID, wrong parent, or self-parent)
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--parent", ROOT_ID, "--session", GRANDCHILD_ID],
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--parent", OTHER_ROOT_ID, "--session", CHILD_ID],
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--parent", CHILD_ID, "--session", CHILD_ID],
        // Unsafe project path (symlinked project)
        vec!["antigravity", "acp", "session", "load", "--project", proj_symlink.to_str().unwrap(), "--parent", ROOT_ID, "--session", CHILD_ID],
        // Other commands not loosened
        vec!["antigravity", "acp", "session", "mode", "--project", proj, "--session", CHILD_ID, "--expect", "default", "--mode", "plan"],
        vec!["antigravity", "acp", "session", "model", "--project", proj, "--session", CHILD_ID, "--model", "gemini-4-hydrogen"],
        vec!["antigravity", "acp", "session", "set-model", "--project", proj, "--session", CHILD_ID, "--model", "gemini-4-hydrogen-low"],
        vec!["antigravity", "acp", "turn", "events", "--project", proj, "--session", CHILD_ID, "--text", "x"],
        vec!["antigravity", "acp", "turn", "stream", "--project", proj, "--session", CHILD_ID, "--text", "x"],
        vec!["antigravity", "acp", "turn", "steer", "--project", proj, "--session", CHILD_ID, "--text", "x", "--steer", "y"],
    ];

    for argv in bad_cases {
        let out = env.run(&argv);
        assert!(!out.status.success(), "expected failure for {argv:?}");
        assert!(out.stdout.is_empty(), "expected empty stdout on failure for {argv:?}");
        let rpcs = env.take_rpc_log();
        for rpc in &rpcs {
            let m = rpc["method"].as_str().unwrap_or("");
            assert!(
                !matches!(m, "session/load" | "session/resume" | "session/prompt" | "session/fork"),
                "forbidden RPC {m} dispatched on rejected args {argv:?}: {rpcs:?}"
            );
        }
    }

    // 4. Different profile with matching IDs (HOME=other_home) fails closed BEFORE any RPC,
    // even when env.brain has valid ROOT_ID -> CHILD_ID in project and session/list returns ROOT_ID!
    // Subcase A: other_home has no CHILD_ID at all.
    for argv in [
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID],
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID, "--text", "x"],
        vec!["antigravity", "acp", "session", "fork", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID],
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--brain", brain, "--parent", ROOT_ID, "--session", CHILD_ID],
    ] {
        let out = env.run_with_home(Some(&env.other_home), &argv);
        assert!(!out.status.success(), "other_home subcase A should fail for {argv:?}");
        assert!(out.stdout.is_empty());
        assert!(env.take_rpc_log().is_empty());
    }
    // Subcase B: other_home has matching ROOT_ID -> CHILD_ID, but scoped to other_project.
    env.write_descriptor_in(&env.other_brain, ROOT_ID, CHILD_ID, json!([other_uri]));
    env.write_transcript_in(&env.other_brain, CHILD_ID, &[completed_step(0)]);
    for argv in [
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID],
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID, "--text", "x"],
        vec!["antigravity", "acp", "session", "fork", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID],
    ] {
        let out = env.run_with_home(Some(&env.other_home), &argv);
        assert!(!out.status.success(), "other_home subcase B should fail for {argv:?}");
        assert!(out.stdout.is_empty());
        assert!(env.take_rpc_log().is_empty());
    }
    // Subcase C: other_home has matching CHILD_ID in project, but under OTHER_ROOT_ID (parent mismatch).
    fs::remove_dir_all(env.other_brain.join(ROOT_ID)).unwrap();
    env.write_descriptor_in(&env.other_brain, OTHER_ROOT_ID, CHILD_ID, uris.clone());
    let wrong_parent_other_profile = env.run_with_home(
        Some(&env.other_home),
        &["antigravity", "acp", "session", "load", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID],
    );
    assert!(!wrong_parent_other_profile.status.success());
    assert!(wrong_parent_other_profile.stdout.is_empty());
    assert!(env.take_rpc_log().is_empty());

    // 5. Missing or symlinked HOME fails closed BEFORE spawning agy acp.
    let home_symlink = env.dir.join("home_link");
    symlink(&env.home, &home_symlink).unwrap();
    for bad_home in [None, Some(home_symlink.as_path())] {
        let out = env.run_with_home(
            bad_home,
            &["antigravity", "acp", "session", "load", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID],
        );
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(env.take_rpc_log().is_empty());
    }

    // 6. Forged local descriptor pointing to a root NOT in session/list for project still fails
    // BEFORE any child load/resume/prompt/fork!
    let fake_root = "77777777-7777-4777-8777-777777777777";
    let fake_child = "88888888-8888-4888-8888-888888888888";
    env.write_descriptor(fake_root, fake_child, uris);
    env.write_transcript(fake_child, &[completed_step(0)]);
    let forged = env.run(&[
        "antigravity", "acp", "session", "load", "--project", proj, "--parent", fake_root, "--session", fake_child,
    ]);
    assert!(!forged.status.success());
    assert!(forged.stdout.is_empty());
    let rpcs = env.take_rpc_log();
    assert!(rpcs.iter().any(|r| r["method"] == "session/list"));
    assert!(
        rpcs.iter().all(|r| !matches!(r["method"].as_str(), Some("session/load" | "session/resume" | "session/prompt" | "session/fork"))),
        "forged root triggered child RPC: {rpcs:?}"
    );
}

#[test]
fn fork_wrapper_verifies_paginated_root_in_workspace_before_forking_child() {
    let script = r#"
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
        "agentCapabilities": {
            "sessionCapabilities": {"list": {}, "fork": {}}
        }
    }
})

for line in sys.stdin:
    msg = json.loads(line)
    m = msg["method"]
    p = msg.get("params") or {}
    if m == "session/list":
        if p.get("cursor") is None:
            send({"jsonrpc": "2.0", "id": msg["id"], "result": {
                "sessions": [{"sessionId": "other-ws", "cwd": "/tmp/other"}],
                "nextCursor": "page-2"
            }})
        else:
            send({"jsonrpc": "2.0", "id": msg["id"], "result": {
                "sessions": [{"sessionId": "root-1", "cwd": "/tmp/proj"}],
                "nextCursor": None
            }})
    elif m == "session/fork":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {"sessionId": "fork-1"}})
"#;

    let mut cmd = Command::new("/usr/bin/python3");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-u", "-c", script]);
    let config = Config {
        timeout: Duration::from_secs(3),
        shutdown_timeout: Duration::from_secs(2),
        ..Config::default()
    };
    let mut wrapper = AcpForkWrapper::connect(cmd, config).unwrap();
    let ws = WorkspaceFilter::exact("/tmp/proj").unwrap();

    // Absent root fails closed without forking.
    let err = wrapper
        .fork_verified_child_in_workspace(&SessionForkRequest::new("child-1", "/tmp/proj"), &ws, "missing-root")
        .unwrap_err();
    assert!(matches!(err, ForkError::ParentNotFoundInWorkspace { .. }));

    // Paginated root succeeds and creates independent fork.
    let forked = wrapper
        .fork_verified_child_in_workspace(&SessionForkRequest::new("child-1", "/tmp/proj"), &ws, "root-1")
        .unwrap();
    assert_eq!(forked.parent_session_id(), "child-1");
    assert_eq!(forked.child_session_id(), "fork-1");
    let _ = wrapper.shutdown();
}

#[test]
fn running_child_allows_snapshot_load_and_fork_without_mutation_and_rejects_turn_start_and_bad_targets() {
    let env = FakeAgyEnv::new("running-child");
    let proj_uri = file_uri(&env.project);
    let other_uri = file_uri(&env.other_project);
    let uris = json!([proj_uri, "file:///private/var/empty"]);

    // Parent, running direct child (pre-PLANNER_RESPONSE: SYSTEM_MESSAGE only), and running grandchild (tool-pending).
    let parent_step = completed_step(0);
    env.write_transcript(ROOT_ID, std::slice::from_ref(&parent_step));
    env.write_descriptor(ROOT_ID, CHILD_ID, uris.clone());
    let child_running_steps = vec![json!({
        "step_index": 0,
        "type": "SYSTEM_MESSAGE",
        "status": "DONE",
        "source": "SYSTEM",
        "created_at": "2026-12-20T00:00:00Z",
    })];
    env.write_transcript(CHILD_ID, &child_running_steps);

    env.write_descriptor(CHILD_ID, GRANDCHILD_ID, uris.clone());
    let gc_running_steps = vec![
        json!({
            "step_index": 0,
            "type": "SYSTEM_MESSAGE",
            "status": "DONE",
            "source": "SYSTEM",
            "created_at": "2026-12-20T00:00:00Z",
        }),
        json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "RUNNING",
            "source": "MODEL",
            "created_at": "2026-12-20T00:00:01Z",
            "tool_calls": [{"name": "read_file"}],
        }),
    ];
    env.write_transcript(GRANDCHILD_ID, &gc_running_steps);

    let parent_tx_path = env.brain.join(ROOT_ID).join(".system_generated").join("logs").join("transcript.jsonl");
    let child_tx_path = env.brain.join(CHILD_ID).join(".system_generated").join("logs").join("transcript.jsonl");
    let child_desc_path = env.brain.join(ROOT_ID).join(".system_generated").join("subagents").join(format!("{CHILD_ID}.json"));
    let gc_tx_path = env.brain.join(GRANDCHILD_ID).join(".system_generated").join("logs").join("transcript.jsonl");
    let parent_tx_before = fs::read_to_string(&parent_tx_path).unwrap();
    let child_tx_before = fs::read_to_string(&child_tx_path).unwrap();
    let child_desc_before = fs::read_to_string(&child_desc_path).unwrap();
    let gc_tx_before = fs::read_to_string(&gc_tx_path).unwrap();

    let proj = env.project.to_str().unwrap();
    let other = env.other_project.to_str().unwrap();

    // 1. Standalone load and fork succeed on running direct child (even before PLANNER_RESPONSE).
    let load_out = env.run(&[
        "antigravity", "acp", "session", "load", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID,
    ]);
    assert!(load_out.status.success(), "{}", String::from_utf8_lossy(&load_out.stderr));
    let load_json: Value = serde_json::from_slice(&load_out.stdout).unwrap();
    assert_eq!(load_json["result"]["session_id"], CHILD_ID);
    assert_eq!(load_json["result"]["parent_id"], ROOT_ID);
    assert_eq!(load_json["result"]["root_id"], ROOT_ID);
    assert_eq!(load_json["result"]["agent_text"], format!("replayed:{CHILD_ID}"));
    let rpcs = env.take_rpc_log();
    assert_eq!(
        rpcs.iter().map(|r| r["method"].as_str().unwrap()).collect::<Vec<_>>(),
        vec!["initialize", "session/list", "session/load"]
    );

    let fork_out = env.run(&[
        "antigravity", "acp", "session", "fork", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID,
    ]);
    assert!(fork_out.status.success(), "{}", String::from_utf8_lossy(&fork_out.stderr));
    let fork_json: Value = serde_json::from_slice(&fork_out.stdout).unwrap();
    assert_eq!(fork_json["result"]["session_id"], FORK_ID);
    assert_eq!(fork_json["result"]["parent_id"], CHILD_ID);
    let rpcs = env.take_rpc_log();
    assert_eq!(
        rpcs.iter().map(|r| r["method"].as_str().unwrap()).collect::<Vec<_>>(),
        vec!["initialize", "session/list", "session/fork"]
    );

    // 2. Running grandchild succeeds for load and fork with direct parent (CHILD_ID).
    let gc_load = env.run(&[
        "antigravity", "acp", "session", "load", "--project", proj, "--parent", CHILD_ID, "--session", GRANDCHILD_ID,
    ]);
    assert!(gc_load.status.success(), "{}", String::from_utf8_lossy(&gc_load.stderr));
    let gc_load_json: Value = serde_json::from_slice(&gc_load.stdout).unwrap();
    assert_eq!(gc_load_json["result"]["parent_id"], CHILD_ID);
    assert_eq!(gc_load_json["result"]["root_id"], ROOT_ID);
    let _ = env.take_rpc_log();

    let gc_fork = env.run(&[
        "antigravity", "acp", "session", "fork", "--project", proj, "--parent", CHILD_ID, "--session", GRANDCHILD_ID,
    ]);
    assert!(gc_fork.status.success(), "{}", String::from_utf8_lossy(&gc_fork.stderr));
    let gc_fork_json: Value = serde_json::from_slice(&gc_fork.stdout).unwrap();
    assert_eq!(gc_fork_json["result"]["parent_id"], GRANDCHILD_ID);
    let _ = env.take_rpc_log();

    // Source files were not mutated by load or fork.
    assert_eq!(fs::read_to_string(&parent_tx_path).unwrap(), parent_tx_before);
    assert_eq!(fs::read_to_string(&child_tx_path).unwrap(), child_tx_before);
    assert_eq!(fs::read_to_string(&child_desc_path).unwrap(), child_desc_before);
    assert_eq!(fs::read_to_string(&gc_tx_path).unwrap(), gc_tx_before);

    // 3. Negative regression: turn start (--session resume+prompt and --load-session load+prompt)
    // and all other mutating/non-snapshot commands MUST still fail closed BEFORE spawning agy acp
    // for both pre-PLANNER_RESPONSE and tool-pending running children.
    for (parent, target) in [(ROOT_ID, CHILD_ID), (CHILD_ID, GRANDCHILD_ID)] {
        for argv in [
            vec!["antigravity", "acp", "turn", "start", "--project", proj, "--parent", parent, "--session", target, "--text", "never"],
            vec!["antigravity", "acp", "turn", "start", "--project", proj, "--parent", parent, "--load-session", target, "--text", "never"],
        ] {
            let out = env.run(&argv);
            assert!(!out.status.success(), "turn start must fail closed on running child: {argv:?}");
            assert!(out.stdout.is_empty());
            assert!(env.take_rpc_log().is_empty(), "running child turn start spawned RPC: {argv:?}");
        }
        for argv in [
            vec!["antigravity", "acp", "turn", "start", "--project", proj, "--session", target, "--text", "never"],
            vec!["antigravity", "acp", "turn", "start", "--project", proj, "--load-session", target, "--text", "never"],
            vec!["antigravity", "acp", "session", "load", "--project", proj, "--session", target],
            vec!["antigravity", "acp", "session", "fork", "--project", proj, "--session", target],
        ] {
            let out = env.run(&argv);
            assert!(!out.status.success(), "un-parented child target must fail closed: {argv:?}");
            assert!(out.stdout.is_empty());
            let rpcs = env.take_rpc_log();
            assert!(
                rpcs.iter().all(|r| !matches!(r["method"].as_str(), Some("session/load" | "session/resume" | "session/prompt" | "session/fork"))),
                "forbidden child RPC dispatched without --parent: {argv:?} -> {rpcs:?}"
            );
        }
    }

    // Also reject a non-DONE PLANNER_RESPONSE without tool_calls on turn start while allowing load/fork.
    env.write_transcript(
        CHILD_ID,
        &[json!({
            "step_index": 0,
            "type": "PLANNER_RESPONSE",
            "status": "RUNNING",
            "source": "MODEL",
            "created_at": "2026-12-20T00:00:00Z",
        })],
    );
    assert!(env.run(&[
        "antigravity", "acp", "session", "load", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID,
    ]).status.success());
    let _ = env.take_rpc_log();
    assert!(env.run(&[
        "antigravity", "acp", "session", "fork", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID,
    ]).status.success());
    let _ = env.take_rpc_log();
    for argv in [
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID, "--text", "x"],
        vec!["antigravity", "acp", "turn", "start", "--project", proj, "--parent", ROOT_ID, "--load-session", CHILD_ID, "--text", "x"],
    ] {
        let out = env.run(&argv);
        assert!(!out.status.success());
        assert!(env.take_rpc_log().is_empty());
    }

    // 4. Wrong targeting, wrong profile, forged root, empty/malformed/symlinked transcripts fail closed for snapshot load/fork.
    for argv in [
        vec!["antigravity", "acp", "session", "load", "--project", other, "--parent", ROOT_ID, "--session", CHILD_ID],
        vec!["antigravity", "acp", "session", "fork", "--project", other, "--parent", ROOT_ID, "--session", CHILD_ID],
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--parent", ROOT_ID, "--session", GRANDCHILD_ID],
        vec!["antigravity", "acp", "session", "fork", "--project", proj, "--parent", ROOT_ID, "--session", GRANDCHILD_ID],
        vec!["antigravity", "acp", "session", "load", "--project", proj, "--parent", OTHER_ROOT_ID, "--session", CHILD_ID],
        vec!["antigravity", "acp", "session", "fork", "--project", proj, "--parent", OTHER_ROOT_ID, "--session", CHILD_ID],
    ] {
        let out = env.run(&argv);
        assert!(!out.status.success(), "expected wrong-target failure for {argv:?}");
        assert!(out.stdout.is_empty());
        assert!(env.take_rpc_log().is_empty());
    }

    // Wrong profile fails closed.
    env.write_descriptor_in(&env.other_brain, ROOT_ID, CHILD_ID, json!([other_uri]));
    env.write_transcript_in(&env.other_brain, CHILD_ID, &child_running_steps);
    for sub in ["load", "fork"] {
        let out = env.run_with_home(
            Some(&env.other_home),
            &["antigravity", "acp", "session", sub, "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID],
        );
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(env.take_rpc_log().is_empty());
    }

    // Forged root not in session/list fails before session/load or session/fork.
    let fake_root = "77777777-7777-4777-8777-777777777777";
    let fake_child = "88888888-8888-4888-8888-888888888888";
    env.write_descriptor(fake_root, fake_child, uris);
    env.write_transcript(fake_child, &child_running_steps);
    for sub in ["load", "fork"] {
        let out = env.run(&[
            "antigravity", "acp", "session", sub, "--project", proj, "--parent", fake_root, "--session", fake_child,
        ]);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        let rpcs = env.take_rpc_log();
        assert!(rpcs.iter().all(|r| !matches!(r["method"].as_str(), Some("session/load" | "session/fork"))));
    }

    // Empty, malformed, missing, and symlinked transcripts fail closed before spawning agy acp.
    env.write_transcript(CHILD_ID, &[]);
    for sub in ["load", "fork"] {
        assert!(!env.run(&["antigravity", "acp", "session", sub, "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID]).status.success());
        assert!(env.take_rpc_log().is_empty());
    }
    fs::write(&child_tx_path, "{bad json\n").unwrap();
    for sub in ["load", "fork"] {
        assert!(!env.run(&["antigravity", "acp", "session", sub, "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID]).status.success());
        assert!(env.take_rpc_log().is_empty());
    }
    fs::remove_file(&child_tx_path).unwrap();
    for sub in ["load", "fork"] {
        assert!(!env.run(&["antigravity", "acp", "session", sub, "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID]).status.success());
        assert!(env.take_rpc_log().is_empty());
    }
    let real_tx = env.dir.join("real_tx.jsonl");
    fs::write(&real_tx, format!("{}\n", child_running_steps[0])).unwrap();
    symlink(&real_tx, &child_tx_path).unwrap();
    for sub in ["load", "fork"] {
        assert!(!env.run(&["antigravity", "acp", "session", sub, "--project", proj, "--parent", ROOT_ID, "--session", CHILD_ID]).status.success());
        assert!(env.take_rpc_log().is_empty());
    }

    // 5. CLI help text accurately documents snapshot vs completed child behavior.
    for sub in ["load", "fork"] {
        let help = env.run(&["antigravity", "acp", "session", sub, "--help"]);
        assert!(help.status.success());
        let text = String::from_utf8_lossy(&help.stdout);
        let normalized: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(normalized.contains("partial snapshots of running children"), "{sub} help: {text}");
    }
    let turn_help = env.run(&["antigravity", "acp", "turn", "start", "--help"]);
    assert!(turn_help.status.success());
    let turn_text = String::from_utf8_lossy(&turn_help.stdout);
    let normalized_turn: String = turn_text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(normalized_turn.contains("when targeting a completed child"), "turn help: {turn_text}");
    assert!(!normalized_turn.contains("partial snapshots"), "turn help: {turn_text}");
}
