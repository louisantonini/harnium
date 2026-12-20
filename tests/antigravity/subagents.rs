//! Integration tests for Antigravity `subagents.list` (`conversation subagent list`).
//!
//! Uses a synthetic fake `agy` executable on an isolated disposable `PATH` and
//! synthetic brain directories in `std::env::temp_dir()`.

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const TARGET_VERSION: &str = "1.5.31";
const PARENT_ID: &str = "12345678-abcd-4567-89ab-000000000010";
const CHILD_A: &str = "12345678-abcd-4567-89ab-000000000021";
const CHILD_B: &str = "12345678-abcd-4567-89ab-000000000022";
const CHILD_C: &str = "12345678-abcd-4567-89ab-000000000023";

struct TestEnv {
    dir: PathBuf,
    brain: PathBuf,
    trace: PathBuf,
}

impl TestEnv {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "harnctl-ag-subagents-{name}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();

        let fake_agy = dir.join("agy");
        fs::write(&fake_agy, format!("#!/bin/sh\necho \"{TARGET_VERSION}\"\n")).unwrap();
        let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&fake_agy, perms).unwrap();

        let brain = dir.join("brain");
        fs::create_dir_all(&brain).unwrap();
        let trace = dir.join("trace.jsonl");
        fs::write(&trace, "").unwrap();
        Self { dir, brain, trace }
    }

    fn subagents_dir(&self, parent: &str) -> PathBuf {
        let dir = self
            .brain
            .join(parent)
            .join(".system_generated")
            .join("subagents");
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_descriptor(&self, parent: &str, child: &str, body: &Value) {
        let path = self.subagents_dir(parent).join(format!("{child}.json"));
        fs::write(path, body.to_string()).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_harnctl"))
            .env_clear()
            .env("PATH", &self.dir)
            .env("HOME", &self.dir)
            .arg("antigravity")
            .arg(format!("--trace={}", self.trace.display()))
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn subagent_list_preserves_descriptors_workspace_uris_raw_state_and_sort_order() {
    let env = TestEnv::new("full");
    // Write out-of-order and ignore non-json file; CHILD_A keeps ALIVE despite a DONE transcript.
    env.write_descriptor(
        PARENT_ID,
        CHILD_B,
        &json!({
            "conversationId": CHILD_B,
            "state": "SUBAGENT_STATE_KILLED",
            "spawnStepIndex": 5
        }),
    );
    env.write_descriptor(
        PARENT_ID,
        CHILD_A,
        &json!({
            "conversationId": CHILD_A,
            "subagentDescriptor": {"typeName": "self", "role": "Direct Child"},
            "state": "SUBAGENT_STATE_ALIVE",
            "spawnStepIndex": 2,
            "workspaceUris": ["file:///tmp/project-alpha", "file:///tmp/home-alpha"]
        }),
    );
    fs::write(env.subagents_dir(PARENT_ID).join("notes.txt"), "ignored").unwrap();

    // Even when child transcript finished, subagents.list must preserve raw registry_state.
    let child_logs = env
        .brain
        .join(CHILD_A)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&child_logs).unwrap();
    fs::write(
        child_logs.join("transcript.jsonl"),
        json!({"step_index": 0, "type": "PLANNER_RESPONSE", "status": "DONE", "source": "MODEL", "created_at": "2026-12-20T00:00:00Z"}).to_string() + "\n",
    )
    .unwrap();

    let out = env.run(&[
        "conversation",
        "subagent",
        "list",
        "--brain",
        env.brain.to_str().unwrap(),
        "--parent",
        PARENT_ID,
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["meta"]["binding"], "subagents.list");
    assert_eq!(payload["meta"]["outcome"], "observed");
    assert_eq!(payload["result"]["parent"], PARENT_ID);

    let children = payload["result"]["children"].as_array().unwrap();
    assert_eq!(children.len(), 2);
    assert_eq!(
        children[0],
        json!({
            "id": CHILD_A,
            "registry_state": "SUBAGENT_STATE_ALIVE",
            "spawn_step": 2,
            "descriptor": {"type_name": "self", "role": "Direct Child"},
            "workspace_uris": ["file:///tmp/project-alpha", "file:///tmp/home-alpha"],
            "omitted_fields": []
        })
    );
    assert_eq!(
        children[1],
        json!({
            "id": CHILD_B,
            "registry_state": "SUBAGENT_STATE_KILLED",
            "spawn_step": 5,
            "descriptor": null,
            "workspace_uris": null,
            "omitted_fields": []
        })
    );

    let trace: Value =
        serde_json::from_str(fs::read_to_string(&env.trace).unwrap().trim()).unwrap();
    assert_eq!(trace["binding"], "subagents.list");
    assert_eq!(trace["outcome"], "observed");
}

#[test]
fn subagent_list_omits_unsafe_or_unknown_fields_explicitly_and_handles_missing_subagents_dir() {
    let env = TestEnv::new("omit-empty");
    let leaf_parent = CHILD_C;
    fs::create_dir_all(env.brain.join(leaf_parent).join(".system_generated")).unwrap();

    let empty_out = env.run(&[
        "conversation",
        "subagent",
        "list",
        "--brain",
        env.brain.to_str().unwrap(),
        "--parent",
        leaf_parent,
    ]);
    assert!(empty_out.status.success());
    let empty_payload: Value = serde_json::from_slice(&empty_out.stdout).unwrap();
    assert_eq!(empty_payload["result"]["children"], json!([]));

    env.write_descriptor(
        PARENT_ID,
        CHILD_A,
        &json!({
            "conversationId": CHILD_A,
            "subagentDescriptor": {
                "typeName": "research",
                "role": "Scout",
                "privatePrompt": "TOP_SECRET_PROMPT"
            },
            "state": "SUBAGENT_STATE_ALIVE",
            "workspaceUris": ["file:///tmp/ok", "https://user:pass@example.com/repo"],
            "lastUserInput": "SECRET_INPUT",
            "transcriptPath": "/tmp/secret/transcript.jsonl"
        }),
    );

    let out = env.run(&[
        "conversation",
        "subagent",
        "list",
        "--brain",
        env.brain.to_str().unwrap(),
        "--parent",
        PARENT_ID,
    ]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    for secret in ["TOP_SECRET_PROMPT", "SECRET_INPUT", "/tmp/secret", "user:pass"] {
        assert!(!stdout.contains(secret), "leaked {secret}");
    }
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        payload["result"]["children"][0],
        json!({
            "id": CHILD_A,
            "registry_state": "SUBAGENT_STATE_ALIVE",
            "spawn_step": null,
            "descriptor": {"type_name": "research", "role": "Scout"},
            "workspace_uris": null,
            "omitted_fields": [
                "lastUserInput",
                "subagentDescriptor.privatePrompt",
                "transcriptPath",
                "workspaceUris"
            ]
        })
    );
}

#[test]
fn subagent_list_rejects_missing_parent_malformed_json_bad_filenames_and_symlinks() {
    let env = TestEnv::new("neg");
    let brain = env.brain.to_str().unwrap();

    // Missing parent and invalid UUID fail closed without stdout.
    for bad_parent in [PARENT_ID, "not-a-uuid", "../escape"] {
        let out = env.run(&[
            "conversation",
            "subagent",
            "list",
            "--brain",
            brain,
            "--parent",
            bad_parent,
        ]);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }

    // Bad child filename fails.
    let sub_dir = env.subagents_dir(PARENT_ID);
    let bad_file = sub_dir.join("not-a-uuid.json");
    fs::write(&bad_file, "{}").unwrap();
    let out = env.run(&[
        "conversation",
        "subagent",
        "list",
        "--brain",
        brain,
        "--parent",
        PARENT_ID,
    ]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    fs::remove_file(&bad_file).unwrap();

    // Symlinked descriptor fails.
    let target = env.dir.join("outside.json");
    fs::write(
        &target,
        json!({"conversationId": CHILD_A, "state": "SUBAGENT_STATE_ALIVE"}).to_string(),
    )
    .unwrap();
    let link_path = sub_dir.join(format!("{CHILD_A}.json"));
    symlink(&target, &link_path).unwrap();
    let sym_out = env.run(&[
        "conversation",
        "subagent",
        "list",
        "--brain",
        brain,
        "--parent",
        PARENT_ID,
    ]);
    assert!(!sym_out.status.success());
    assert!(sym_out.stdout.is_empty());
}
