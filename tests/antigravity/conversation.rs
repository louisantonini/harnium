//! Integration tests for Antigravity `session.activity` and `session.metadata`
//! (`conversation activity` and `conversation metadata`).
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
const SESSION_ID: &str = "12345678-abcd-4567-89ab-000000000010";

struct TestEnv {
    dir: PathBuf,
    brain: PathBuf,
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
            "harnctl-ag-parent-{name}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();

        let fake_agy = dir.join("agy");
        let script = format!("#!/bin/sh\necho \"{TARGET_VERSION}\"\n");
        fs::write(&fake_agy, script).unwrap();
        let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&fake_agy, perms).unwrap();

        let brain = dir.join("brain");
        fs::create_dir_all(&brain).unwrap();
        Self { dir, brain }
    }

    fn write_transcript(&self, session: &str, lines: &[Value]) -> PathBuf {
        let logs = self
            .brain
            .join(session)
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs).unwrap();
        let path = logs.join("transcript.jsonl");
        let body = lines
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(
            &path,
            if body.is_empty() {
                body
            } else {
                format!("{body}\n")
            },
        )
        .unwrap();
        path
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_harnctl"))
            .args(args)
            .env("PATH", &self.dir)
            .output()
            .unwrap()
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn step_record(step_index: u64, kind: &str, model: Option<&str>) -> Value {
    json!({
        "step_index": step_index,
        "type": kind,
        "status": "DONE",
        "source": "USER",
        "created_at": format!("2026-12-20T10:00:0{step_index}Z"),
        "model": model,
        "text": "private message content that must not be emitted"
    })
}

#[test]
fn parent_activity_preserves_non_secret_step_metadata_and_discloses_omissions() {
    let env = TestEnv::new("step-metadata");
    env.write_transcript(
        SESSION_ID,
        &[json!({
            "step_index": 0,
            "type": "PLANNER_RESPONSE",
            "status": "ERROR",
            "source": "MODEL",
            "created_at": "2026-12-20T10:00:00Z",
            "model": "gemini-4-hydrogen",
            "input_tokens": 120,
            "output_tokens": 45,
            "cache_read_tokens": 30,
            "error": "tool read_file failed",
            "truncated_fields": ["content"],
            "thinking": "SECRET_THINKING_MUST_NOT_APPEAR",
            "content": "SECRET_CONTENT_MUST_NOT_APPEAR",
            "tool_calls": [{
                "id": "tc-1",
                "name": "read_file",
                "status": "ERROR",
                "args": {"Path": "/secret/path.txt"}
            }]
        })],
    );

    let out = env.run(&[
        "antigravity",
        "conversation",
        "activity",
        "--brain",
        env.brain.to_str().unwrap(),
        "--session",
        SESSION_ID,
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("SECRET_THINKING_MUST_NOT_APPEAR"));
    assert!(!stdout.contains("SECRET_CONTENT_MUST_NOT_APPEAR"));
    assert!(!stdout.contains("/secret/path.txt"));

    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    let step = &payload["result"]["steps"][0];
    assert_eq!(step["input_tokens"], 120);
    assert_eq!(step["output_tokens"], 45);
    assert_eq!(step["cache_read_tokens"], 30);
    assert_eq!(step["error"], "tool read_file failed");
    assert_eq!(step["truncated_fields"], json!(["content"]));
    assert_eq!(step["omitted_fields"], json!(["content", "thinking"]));
    assert_eq!(
        step["tool_calls"],
        json!([{
            "id": "tc-1",
            "name": "read_file",
            "status": "ERROR",
            "omitted_fields": ["args"]
        }])
    );
}

#[test]
fn parent_activity_returns_bounded_steps_without_text() {
    let env = TestEnv::new("activity");
    env.write_transcript(
        SESSION_ID,
        &[
            step_record(0, "CORTEX_STEP_TYPE_USER_INPUT", None),
            step_record(
                1,
                "CORTEX_STEP_TYPE_PLANNER_RESPONSE",
                Some("gemini-2.5-pro"),
            ),
            step_record(2, "CORTEX_STEP_TYPE_TOOL_CALL", Some("gemini-2.5-flash")),
        ],
    );

    let out = env.run(&[
        "antigravity",
        "conversation",
        "activity",
        "--brain",
        env.brain.to_str().unwrap(),
        "--session",
        SESSION_ID,
        "--limit",
        "2",
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["meta"]["binding"], "session.activity");
    assert_eq!(payload["result"]["session"], SESSION_ID);
    assert_eq!(payload["result"]["limit"], 2);
    assert_eq!(payload["result"]["total_steps"], 3);
    assert_eq!(payload["result"]["omitted_steps"], 1);
    assert_eq!(payload["result"]["truncated"], true);
    assert_eq!(payload["result"]["truncation_reason"], "tail_limit");
    let steps = payload["result"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["step"], 1);
    assert_eq!(steps[1]["step"], 2);
    assert!(steps[0].get("text").is_none());
    assert!(steps[1].get("text").is_none());

    let full_out = env.run(&[
        "antigravity",
        "conversation",
        "activity",
        "--brain",
        env.brain.to_str().unwrap(),
        "--session",
        SESSION_ID,
        "--limit",
        "5",
    ]);
    assert!(full_out.status.success());
    let full_payload: Value = serde_json::from_slice(&full_out.stdout).unwrap();
    assert_eq!(full_payload["result"]["limit"], 5);
    assert_eq!(full_payload["result"]["total_steps"], 3);
    assert_eq!(full_payload["result"]["omitted_steps"], 0);
    assert_eq!(full_payload["result"]["truncated"], false);
    assert!(full_payload["result"]["truncation_reason"].is_null());
    assert_eq!(full_payload["result"]["steps"].as_array().unwrap().len(), 3);
}

#[test]
fn parent_metadata_returns_step_count_last_step_and_latest_non_null_model() {
    let env = TestEnv::new("metadata");
    env.write_transcript(
        SESSION_ID,
        &[
            step_record(0, "CORTEX_STEP_TYPE_USER_INPUT", Some("gemini-2.5-pro")),
            step_record(
                1,
                "CORTEX_STEP_TYPE_PLANNER_RESPONSE",
                Some("gemini-2.5-flash"),
            ),
            step_record(2, "CORTEX_STEP_TYPE_USER_INPUT", None),
        ],
    );

    let out = env.run(&[
        "antigravity",
        "conversation",
        "metadata",
        "--brain",
        env.brain.to_str().unwrap(),
        "--session",
        SESSION_ID,
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["meta"]["binding"], "session.metadata");
    assert_eq!(payload["result"]["session"], SESSION_ID);
    assert_eq!(payload["result"]["step_count"], 3);
    assert_eq!(payload["result"]["model"], "gemini-2.5-flash");
    assert_eq!(payload["result"]["last_step"]["step"], 2);
    assert!(payload["result"]["last_step"]["model"].is_null());
    assert!(payload["result"]["last_step"].get("text").is_none());
}

#[test]
fn parent_empty_transcript_returns_zero_count_and_nulls() {
    let env = TestEnv::new("empty");
    env.write_transcript(SESSION_ID, &[]);

    let meta_out = env.run(&[
        "antigravity",
        "conversation",
        "metadata",
        "--brain",
        env.brain.to_str().unwrap(),
        "--session",
        SESSION_ID,
    ]);
    assert!(meta_out.status.success());
    let meta_payload: Value = serde_json::from_slice(&meta_out.stdout).unwrap();
    assert_eq!(meta_payload["result"]["step_count"], 0);
    assert!(meta_payload["result"]["last_step"].is_null());
    assert!(meta_payload["result"]["model"].is_null());

    let act_out = env.run(&[
        "antigravity",
        "conversation",
        "activity",
        "--brain",
        env.brain.to_str().unwrap(),
        "--session",
        SESSION_ID,
    ]);
    assert!(act_out.status.success());
    let act_payload: Value = serde_json::from_slice(&act_out.stdout).unwrap();
    assert_eq!(act_payload["result"]["steps"].as_array().unwrap().len(), 0);
    assert_eq!(act_payload["result"]["total_steps"], 0);
    assert_eq!(act_payload["result"]["omitted_steps"], 0);
    assert_eq!(act_payload["result"]["truncated"], false);
    assert!(act_payload["result"]["truncation_reason"].is_null());
}

#[test]
fn parent_rejects_invalid_session_and_symlinked_transcript() {
    let env = TestEnv::new("invalid");
    let bad_out = env.run(&[
        "antigravity",
        "conversation",
        "metadata",
        "--brain",
        env.brain.to_str().unwrap(),
        "--session",
        "not-a-uuid",
    ]);
    assert!(!bad_out.status.success());

    let logs = env
        .brain
        .join(SESSION_ID)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&logs).unwrap();
    let target = env.dir.join("real_transcript.jsonl");
    fs::write(&target, "").unwrap();
    symlink(&target, logs.join("transcript.jsonl")).unwrap();

    let sym_out = env.run(&[
        "antigravity",
        "conversation",
        "activity",
        "--brain",
        env.brain.to_str().unwrap(),
        "--session",
        SESSION_ID,
    ]);
    assert!(!sym_out.status.success());
}

#[test]
fn child_activity_reports_explicit_tail_clipping_without_content() {
    let env = TestEnv::new("child-activity");
    let child_id = "12345678-abcd-4567-89ab-000000000099";
    let subagents = env
        .brain
        .join(SESSION_ID)
        .join(".system_generated")
        .join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    fs::write(
        subagents.join(format!("{child_id}.json")),
        json!({
            "conversationId": child_id,
            "state": "SUBAGENT_STATE_ALIVE",
            "spawnStepIndex": 1,
        })
        .to_string(),
    )
    .unwrap();
    env.write_transcript(
        child_id,
        &[
            step_record(0, "SYSTEM_MESSAGE", None),
            step_record(1, "PLANNER_RESPONSE", Some("gemini-4-hydrogen")),
            step_record(2, "PLANNER_RESPONSE", Some("gemini-4-hydrogen")),
        ],
    );

    let out = env.run(&[
        "antigravity",
        "conversation",
        "subagent",
        "activity",
        "--brain",
        env.brain.to_str().unwrap(),
        "--parent",
        SESSION_ID,
        "--child",
        child_id,
        "--limit",
        "2",
    ]);
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!stdout.contains("private message content"));
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(payload["meta"]["binding"], "subagents.activity");
    assert_eq!(payload["result"]["limit"], 2);
    assert_eq!(payload["result"]["total_steps"], 3);
    assert_eq!(payload["result"]["omitted_steps"], 1);
    assert_eq!(payload["result"]["truncated"], true);
    assert_eq!(payload["result"]["truncation_reason"], "tail_limit");
    assert_eq!(payload["result"]["steps"].as_array().unwrap().len(), 2);
}
