//! Integration tests for Antigravity `session.resolve` (`conversation resolve`)
//! using a synthetic fake `agy` stdio peer and disposable HOME/project fixtures.

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const TARGET_VERSION: &str = "1.5.31";
const ROOT_ID: &str = "11111111-1111-4111-8111-111111111111";
const CHILD_ID: &str = "22222222-2222-4222-8222-222222222222";
const GRANDCHILD_ID: &str = "33333333-3333-4333-8333-333333333333";
const OTHER_ROOT_ID: &str = "44444444-4444-4444-8444-444444444444";
const OTHER_CHILD_ID: &str = "55555555-5555-4555-8555-555555555555";
const MISSING_ID: &str = "99999999-9999-4999-8999-999999999999";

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
            "harnctl-ag-resolve-{name}-{}-{n}-{nanos}",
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

        let listed_home = json!([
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
home_expected = {home_expected:?}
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
                    }}
                }}
            }}
        }})
    elif method == "session/list":
        sessions = listed if os.environ.get("HOME") == home_expected else []
        send({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"sessions": sessions}}}})
    else:
        send({{"jsonrpc": "2.0", "id": msg["id"], "error": {{"code": -32601, "message": "forbidden method"}}}})
"#,
            log_path = rpc_log.to_str().unwrap(),
            home_expected = home.to_str().unwrap(),
            listed = listed_home,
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

    fn write_transcript(&self, brain: &Path, session: &str, lines: &[Value]) {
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

    fn run_with_home(&self, home: Option<&Path>, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_harnctl"));
        cmd.args(args).env("PATH", &self.bin_dir);
        match home {
            Some(h) => {
                cmd.env("HOME", h);
            }
            None => {
                cmd.env_remove("HOME");
            }
        }
        cmd.output().unwrap()
    }

    fn resolve_ok(&self, project: &Path, session: &str) -> Value {
        let out = self.run_with_home(
            Some(&self.home),
            &[
                "antigravity",
                "conversation",
                "resolve",
                "--project",
                project.to_str().unwrap(),
                "--session",
                session,
            ],
        );
        assert!(
            out.status.success(),
            "expected success for {session}, stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn resolve_err(&self, home: Option<&Path>, project: &Path, session: &str) -> String {
        let out = self.run_with_home(
            home,
            &[
                "antigravity",
                "conversation",
                "resolve",
                "--project",
                project.to_str().unwrap(),
                "--session",
                session,
            ],
        );
        assert!(
            !out.status.success(),
            "expected failure for {session}, stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            out.stdout.is_empty(),
            "failed resolve leaked stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    fn rpc_methods(&self) -> Vec<String> {
        if !self.rpc_log.exists() {
            return Vec::new();
        }
        fs::read_to_string(&self.rpc_log)
            .unwrap()
            .lines()
            .map(|line| {
                serde_json::from_str::<Value>(line).unwrap()["method"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }
}

impl Drop for FakeAgyEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn resolves_root_child_grandchild_and_running_child_using_only_session_list() {
    let env = FakeAgyEnv::new("positive");
    let uris = json!([format!("file://{}", env.project.display()), "file:///private/var/empty"]);
    env.write_descriptor_in(&env.brain, ROOT_ID, CHILD_ID, uris.clone());
    env.write_descriptor_in(&env.brain, CHILD_ID, GRANDCHILD_ID, uris);
    // Pre-PLANNER_RESPONSE / running child transcript must resolve without completion or liveness inference.
    env.write_transcript(
        &env.brain,
        CHILD_ID,
        &[json!({
            "step_index": 0,
            "type": "SYSTEM_MESSAGE",
            "status": "DONE",
            "source": "SYSTEM",
            "created_at": "2026-12-20T00:00:00Z",
        })],
    );

    let root_res = env.resolve_ok(&env.project, ROOT_ID);
    assert_eq!(root_res["meta"]["binding"], "session.resolve");
    assert_eq!(root_res["meta"]["outcome"], "observed");
    assert_eq!(
        root_res["result"],
        json!({
            "session_id": ROOT_ID,
            "parent_id": null,
            "root_id": ROOT_ID,
            "project": env.project.to_str().unwrap(),
        })
    );

    let child_res = env.resolve_ok(&env.project, CHILD_ID);
    assert_eq!(
        child_res["result"],
        json!({
            "session_id": CHILD_ID,
            "parent_id": ROOT_ID,
            "root_id": ROOT_ID,
            "project": env.project.to_str().unwrap(),
        })
    );

    let gc_res = env.resolve_ok(&env.project, GRANDCHILD_ID);
    assert_eq!(
        gc_res["result"],
        json!({
            "session_id": GRANDCHILD_ID,
            "parent_id": CHILD_ID,
            "root_id": ROOT_ID,
            "project": env.project.to_str().unwrap(),
        })
    );

    let methods = env.rpc_methods();
    assert!(!methods.is_empty());
    assert!(
        methods
            .iter()
            .all(|m| m == "initialize" || m == "session/list"),
        "unexpected ACP RPC methods: {methods:?}"
    );

    // Existing --parent requirement on acp session load and fork must remain intact.
    for cmd_args in [
        vec![
            "antigravity",
            "acp",
            "session",
            "load",
            "--project",
            env.project.to_str().unwrap(),
            "--session",
            CHILD_ID,
        ],
        vec![
            "antigravity",
            "acp",
            "session",
            "fork",
            "--project",
            env.project.to_str().unwrap(),
            "--session",
            CHILD_ID,
        ],
    ] {
        let out = env.run_with_home(Some(&env.home), &cmd_args);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }

    // Passing --parent to conversation resolve is rejected.
    let extra_flag = env.run_with_home(
        Some(&env.home),
        &[
            "antigravity",
            "conversation",
            "resolve",
            "--project",
            env.project.to_str().unwrap(),
            "--session",
            CHILD_ID,
            "--parent",
            ROOT_ID,
        ],
    );
    assert!(!extra_flag.status.success());
}

#[test]
fn fails_closed_on_missing_wrong_project_wrong_profile_ambiguity_cycles_and_symlinks() {
    let env = FakeAgyEnv::new("negative");
    let uris = json!([format!("file://{}", env.project.display())]);
    let other_uris = json!([format!("file://{}", env.other_project.display())]);
    env.write_descriptor_in(&env.brain, ROOT_ID, CHILD_ID, uris.clone());
    env.write_descriptor_in(&env.brain, CHILD_ID, GRANDCHILD_ID, uris.clone());
    env.write_descriptor_in(&env.brain, OTHER_ROOT_ID, OTHER_CHILD_ID, other_uris.clone());
    env.write_descriptor_in(&env.other_brain, ROOT_ID, CHILD_ID, uris.clone());

    // Missing / invalid session & wrong workspace / wrong HOME profile.
    env.resolve_err(Some(&env.home), &env.project, "not-a-uuid");
    env.resolve_err(Some(&env.home), &env.project, MISSING_ID);
    env.resolve_err(Some(&env.home), &env.other_project, ROOT_ID);
    env.resolve_err(Some(&env.home), &env.other_project, CHILD_ID);
    env.resolve_err(Some(&env.home), &env.other_project, GRANDCHILD_ID);
    env.resolve_err(Some(&env.home), &env.project, OTHER_CHILD_ID);
    env.resolve_err(Some(&env.other_home), &env.project, ROOT_ID);
    env.resolve_err(Some(&env.other_home), &env.project, CHILD_ID);
    env.resolve_err(None, &env.project, ROOT_ID);

    // Dangling child whose root is not present in ACP session/list fails closed.
    let unpersisted_root = "66666666-6666-4666-8666-666666666666";
    let unpersisted_child = "77777777-7777-4777-8777-777777777777";
    env.write_descriptor_in(&env.brain, unpersisted_root, unpersisted_child, uris.clone());
    env.resolve_err(Some(&env.home), &env.project, unpersisted_child);

    // Duplicate ancestor claim fails closed on both direct child and grandchild.
    env.write_descriptor_in(&env.brain, OTHER_ROOT_ID, CHILD_ID, uris.clone());
    env.resolve_err(Some(&env.home), &env.project, CHILD_ID);
    env.resolve_err(Some(&env.home), &env.project, GRANDCHILD_ID);
    fs::remove_file(
        env.brain
            .join(OTHER_ROOT_ID)
            .join(".system_generated")
            .join("subagents")
            .join(format!("{CHILD_ID}.json")),
    )
    .unwrap();

    // Cycles (self-cycle and 2-cycle) fail closed.
    let cycle_a = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let cycle_b = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    env.write_descriptor_in(&env.brain, cycle_a, cycle_b, uris.clone());
    env.write_descriptor_in(&env.brain, cycle_b, cycle_a, uris.clone());
    env.resolve_err(Some(&env.home), &env.project, cycle_a);
    let self_cycle = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    env.write_descriptor_in(&env.brain, self_cycle, self_cycle, uris);
    env.resolve_err(Some(&env.home), &env.project, self_cycle);

    // Symlinked HOME, --project, and brain/<session> fail closed.
    let project_link = env.dir.join("project_link");
    symlink(&env.project, &project_link).unwrap();
    env.resolve_err(Some(&env.home), &project_link, ROOT_ID);

    let home_link = env.dir.join("home_link");
    symlink(&env.home, &home_link).unwrap();
    env.resolve_err(Some(&home_link), &env.project, ROOT_ID);

    let real_child_dir = env.dir.join("real_child_dir");
    fs::create_dir_all(&real_child_dir).unwrap();
    symlink(&real_child_dir, env.brain.join(GRANDCHILD_ID)).unwrap();
    env.resolve_err(Some(&env.home), &env.project, GRANDCHILD_ID);
}
