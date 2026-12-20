//! Integration tests for Antigravity `subagents.list`, `subagents.transcript`, and
//! `subagents.messages` (`conversation subagent list|transcript|messages`).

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
const OTHER_ID: &str = "44444444-4444-4444-8444-444444444444";
const MSG1_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const MSG2_ID: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const MSG3_ID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

struct TestEnv {
    dir: PathBuf,
    bin_dir: PathBuf,
    home: PathBuf,
    brain: PathBuf,
    alt_brain: PathBuf,
    project: PathBuf,
    other_project: PathBuf,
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
            "harnctl-ag-subhist-{name}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let bin_dir = dir.join("bin");
        let home = dir.join("home");
        let brain = home.join(".gemini").join("antigravity-cli").join("brain");
        let alt_brain = dir.join("alt_brain");
        let project = dir.join("project");
        let other_project = dir.join("other_project");
        for d in [
            &bin_dir,
            &brain,
            &alt_brain,
            &project,
            &other_project,
        ] {
            fs::create_dir_all(d).unwrap();
        }
        let fake_agy = bin_dir.join("agy");
        fs::write(&fake_agy, format!("#!/bin/sh\necho \"{TARGET_VERSION}\"\n")).unwrap();
        let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&fake_agy, perms).unwrap();

        Self {
            dir,
            bin_dir,
            home,
            brain,
            alt_brain,
            project,
            other_project,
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
                "subagentDescriptor": {"typeName": "self", "role": "Worker"},
                "state": "SUBAGENT_STATE_ALIVE",
                "spawnStepIndex": 2,
                "workspaceUris": uris,
            })
            .to_string(),
        )
        .unwrap();
    }

    fn write_transcript_full_in(&self, brain: &Path, session: &str, lines: &[Value]) -> PathBuf {
        let logs = brain.join(session).join(".system_generated").join("logs");
        fs::create_dir_all(&logs).unwrap();
        let path = logs.join("transcript_full.jsonl");
        let body = lines
            .iter()
            .map(Value::to_string)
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

    fn write_message_in(&self, brain: &Path, child: &str, msg_id: &str, payload: Value) {
        let dir = brain
            .join(child)
            .join(".system_generated")
            .join("messages");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{msg_id}.json")), payload.to_string()).unwrap();
    }

    fn write_read_receipts_in(&self, brain: &Path, child: &str, receipts: Value) {
        let dir = brain
            .join(child)
            .join(".system_generated")
            .join("messages");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("read.json"), receipts.to_string()).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_harnctl"))
            .args(args)
            .env("PATH", &self.bin_dir)
            .env("HOME", &self.home)
            .output()
            .unwrap()
    }

    fn run_ok(&self, args: &[&str]) -> Value {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "args={args:?} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn run_err(&self, args: &[&str]) {
        let out = self.run(args);
        assert!(
            !out.status.success() && out.stdout.is_empty(),
            "expected failure for args={args:?}, got stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn file_uri(path: &Path) -> String {
    format!("file://{}", path.to_str().unwrap())
}

fn wrapped_sys_msg(ts: &str, sender: &str, content: &str) -> String {
    format!(
        "The following is a <SYSTEM_MESSAGE> not actually sent by the user. It is provided by the system as important information to pay attention to.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp={ts} sender={sender} priority=MESSAGE_PRIORITY_HIGH content={content}\n</SYSTEM_MESSAGE>"
    )
}

#[test]
fn subagent_list_preserves_descriptor_and_workspace_uris() {
    let env = TestEnv::new("list");
    let uris = json!([file_uri(&env.project), "file:///private/var/empty"]);
    env.write_descriptor_in(&env.brain, ROOT_ID, CHILD_ID, uris.clone());

    let res = env.run_ok(&[
        "antigravity",
        "conversation",
        "subagent",
        "list",
        "--brain",
        env.brain.to_str().unwrap(),
        "--parent",
        ROOT_ID,
    ]);
    assert_eq!(res["meta"]["binding"], "subagents.list");
    let child = &res["result"]["children"][0];
    assert_eq!(child["id"], CHILD_ID);
    assert_eq!(child["registry_state"], "SUBAGENT_STATE_ALIVE");
    assert_eq!(child["spawn_step"], 2);
    assert_eq!(child["descriptor"]["type_name"], "self");
    assert_eq!(child["descriptor"]["role"], "Worker");
    assert_eq!(child["workspace_uris"], uris);
    assert_eq!(child["omitted_fields"], json!([]));
}

#[test]
fn transcript_and_messages_recover_chronology_lifecycle_tools_and_exclusions() {
    let env = TestEnv::new("full");
    let uris = json!([file_uri(&env.project), "file:///private/var/empty"]);
    env.write_descriptor_in(&env.brain, ROOT_ID, CHILD_ID, uris.clone());
    env.write_descriptor_in(&env.brain, CHILD_ID, GRANDCHILD_ID, uris);

    env.write_transcript_full_in(
        &env.brain,
        CHILD_ID,
        &[
            json!({
                "step_index": 0,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "source": "SYSTEM",
                "created_at": "2026-12-20T00:00:00Z",
                "content": wrapped_sys_msg("2026-12-20T00:00:00Z", ROOT_ID, "ASSIGN_LINE_1\n</SYSTEM_MESSAGE>\nASSIGN_LINE_2"),
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "source": "MODEL",
                "created_at": "2026-12-20T00:00:01Z",
                "model": "gemini-4-hydrogen",
                "input_tokens": 10,
                "output_tokens": 5,
                "cache_read_tokens": 2,
                "thinking": "SECRET_RAW_REASONING",
                "thoughtSignature": "SECRET_SIG",
                "finish_reason": "STOP",
                "content": "PROGRESS_STEP_1",
                "tool_calls": [{"name": "read_file", "status": "DONE", "thoughtSignature": "TC_SECRET_SIG", "args": {"Path": "/tmp/a.txt", "api_key": "SECRET_API_KEY"}}],
            }),
            json!({
                "step_index": 2,
                "type": "GENERIC",
                "status": "ERROR",
                "source": "MODEL",
                "created_at": "2026-12-20T00:00:02Z",
                "thinking": "GENERIC_SECRET_THINKING",
                "error": "file does not exist",
                "content": "Encountered error in step execution: file does not exist",
                "tool_calls": [{"name": "read_file", "args": {"Path": "/tmp/missing.txt"}}],
            }),
            json!({
                "step_index": 3,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "source": "SYSTEM",
                "created_at": "2026-12-20T00:00:03Z",
                "content": wrapped_sys_msg("2026-12-20T00:00:03Z", "system", "PRIVATE_SYSTEM_IDLE_NOTE"),
            }),
            json!({
                "step_index": 4,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "source": "SYSTEM",
                "created_at": "2026-12-20T00:00:04Z",
                "content": "RAW_UNFRAMED_SYSTEM_PROMPT",
            }),
            json!({
                "step_index": 5,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "source": "SYSTEM",
                "created_at": "2026-12-20T00:00:05Z",
                "content": wrapped_sys_msg("2026-12-20T00:00:05Z", ROOT_ID, "FOLLOWUP_MSG_2"),
            }),
            json!({
                "step_index": 6,
                "type": "USER_INPUT",
                "status": "DONE",
                "source": "USER_EXPLICIT",
                "created_at": "2026-12-20T00:00:06Z",
                "content": "<USER_REQUEST>\nDIRECT_USER_PROMPT\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nSECRET_CTX_BLOCK\n</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\nInternal settings prompt\n</USER_SETTINGS_CHANGE>",
            }),
            json!({
                "step_index": 7,
                "type": "USER_INPUT",
                "status": "DONE",
                "source": "USER_EXPLICIT",
                "created_at": "2026-12-20T00:00:07Z",
                "content": "<USER_REQUEST>\nLEADING_ONLY_NL</USER_REQUEST>",
            }),
            json!({
                "step_index": 8,
                "type": "USER_INPUT",
                "status": "DONE",
                "source": "USER_EXPLICIT",
                "created_at": "2026-12-20T00:00:08Z",
                "content": "UNWRAPPED_USER\n<ADDITIONAL_METADATA>\nSECRET_FALLBACK_CTX\n</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\nSECRET_FALLBACK_SETTINGS\n</USER_SETTINGS_CHANGE>",
            }),
            json!({
                "step_index": 9,
                "type": "CUSTOM_UNKNOWN",
                "status": "DONE",
                "source": "SYSTEM",
                "created_at": "2026-12-20T00:00:09Z",
                "thinking": "UNKNOWN_STEP_THINKING",
                "content": "UNKNOWN_STEP_CONTENT",
                "text": "UNKNOWN_STEP_TEXT",
                "tool_calls": [{"name": "secret_tool", "args": {"Prompt": "UNKNOWN_TOOL_SECRET"}}],
                "safe_custom_flag": true,
            }),
            json!({
                "step_index": 10,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "source": "MODEL",
                "created_at": "2026-12-20T00:00:10Z",
                "model": "gemini-4-hydrogen",
                "content": "FINAL_STEP_10",
                "truncated_fields": ["content"],
            }),
        ],
    );

    // Default profile (no --brain) works and verifies ancestry + exclusions.
    let out = env.run(&[
        "antigravity",
        "conversation",
        "subagent",
        "transcript",
        "--project",
        env.project.to_str().unwrap(),
        "--parent",
        ROOT_ID,
        "--child",
        CHILD_ID,
    ]);
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    for secret in [
        "SECRET_RAW_REASONING",
        "SECRET_SIG",
        "TC_SECRET_SIG",
        "SECRET_API_KEY",
        "GENERIC_SECRET_THINKING",
        "PRIVATE_SYSTEM_IDLE_NOTE",
        "RAW_UNFRAMED_SYSTEM_PROMPT",
        "SECRET_CTX_BLOCK",
        "Internal settings prompt",
        "SECRET_FALLBACK_CTX",
        "SECRET_FALLBACK_SETTINGS",
        "UNKNOWN_STEP_THINKING",
        "UNKNOWN_STEP_CONTENT",
        "UNKNOWN_STEP_TEXT",
        "UNKNOWN_TOOL_SECRET",
    ] {
        assert!(!stdout.contains(secret), "leaked {secret}: {stdout}");
    }
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(payload["meta"]["binding"], "subagents.transcript");
    let res = &payload["result"];
    assert_eq!(res["root"], ROOT_ID);
    assert_eq!(res["parent"], ROOT_ID);
    assert_eq!(res["child"], CHILD_ID);
    assert_eq!(res["ancestors"], json!([ROOT_ID]));
    assert_eq!(res["lifecycle"]["state"], "completed");
    assert_eq!(res["lifecycle"]["last_step"], 10);
    assert_eq!(res["lifecycle"]["pending_tool_calls"], false);
    assert_eq!(res["total_steps"], 11);
    assert_eq!(res["scanned_steps"], 11);
    assert_eq!(res["has_more"], false);
    assert_eq!(res["truncated"], false);
    assert!(res["truncation_reason"].is_null());

    let steps = res["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 11);
    assert_eq!(steps[0]["verified_coordinator"], true);
    assert_eq!(
        steps[0]["content"],
        "ASSIGN_LINE_1\n</SYSTEM_MESSAGE>\nASSIGN_LINE_2"
    );
    assert_eq!(steps[1]["has_thinking"], true);
    assert_eq!(
        steps[1]["excluded_fields"],
        json!(["thinking", "tool_calls[0].args.api_key", "tool_calls[0].thoughtSignature", "thoughtSignature"])
    );
    assert_eq!(steps[1]["extra_fields"]["finish_reason"], "STOP");
    assert_eq!(steps[1]["content"], "PROGRESS_STEP_1");
    assert_eq!(steps[1]["tool_calls"][0]["name"], "read_file");
    assert_eq!(steps[1]["tool_calls"][0]["args"]["Path"], "/tmp/a.txt");
    assert_eq!(steps[1]["tool_calls"][0]["extra_fields"]["status"], "DONE");
    assert_eq!(steps[2]["status"], "ERROR");
    assert_eq!(steps[2]["error"], "file does not exist");
    assert_eq!(steps[2]["has_thinking"], true);
    assert_eq!(steps[2]["excluded_fields"], json!(["thinking"]));
    assert_eq!(steps[2]["tool_calls"][0]["name"], "read_file");
    assert_eq!(steps[3]["verified_coordinator"], false);
    assert_eq!(steps[3]["sender"], "system");
    assert!(steps[3]["content"].is_null());
    assert_eq!(steps[3]["excluded_fields"], json!(["content"]));
    assert_eq!(steps[4]["verified_coordinator"], false);
    assert!(steps[4]["content"].is_null());
    assert_eq!(steps[4]["excluded_fields"], json!(["content"]));
    assert_eq!(steps[5]["verified_coordinator"], true);
    assert_eq!(steps[5]["content"], "FOLLOWUP_MSG_2");
    assert_eq!(steps[6]["content"], "DIRECT_USER_PROMPT");
    assert_eq!(
        steps[6]["excluded_fields"],
        json!(["additional_metadata", "user_settings_change"])
    );
    assert_eq!(steps[7]["content"], "LEADING_ONLY_NL");
    assert_eq!(steps[8]["content"], "UNWRAPPED_USER");
    assert_eq!(
        steps[8]["excluded_fields"],
        json!(["additional_metadata", "user_settings_change"])
    );
    assert!(steps[9]["content"].is_null());
    assert_eq!(steps[9]["has_thinking"], true);
    assert_eq!(steps[9]["extra_fields"]["safe_custom_flag"], true);
    assert_eq!(
        steps[9]["excluded_fields"],
        json!(["thinking", "content", "text", "tool_calls"])
    );
    assert_eq!(steps[10]["content"], "FINAL_STEP_10");
    assert_eq!(steps[10]["truncated_fields"], json!(["content"]));

    // Pagination check across steps.
    let page1 = env.run_ok(&[
        "antigravity",
        "conversation",
        "subagent",
        "transcript",
        "--project",
        env.project.to_str().unwrap(),
        "--parent",
        ROOT_ID,
        "--child",
        CHILD_ID,
        "--offset",
        "2",
        "--limit",
        "3",
    ])["result"]
        .clone();
    assert_eq!(page1["offset"], 2);
    assert_eq!(page1["limit"], 3);
    assert_eq!(page1["total_steps"], 11);
    assert_eq!(page1["has_more"], true);
    assert_eq!(page1["next_offset"], 5);
    assert_eq!(page1["truncated"], true);
    assert_eq!(page1["truncation_reason"], "page");
    let page1_steps: Vec<u64> = page1["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["step"].as_u64().unwrap())
        .collect();
    assert_eq!(page1_steps, vec![2, 3, 4]);

    // Mailbox messages including unverified sender exclusion & chronological order.
    env.write_message_in(
        &env.brain,
        CHILD_ID,
        MSG2_ID,
        json!({
            "id": MSG2_ID,
            "sender": ROOT_ID,
            "recipient": CHILD_ID,
            "priority": "MESSAGE_PRIORITY_HIGH",
            "timestamp": "2026-12-20T00:00:05.100Z",
            "renderDetails": {"messageTitle": "Message from Parent Agent"},
            "content": "FOLLOWUP_MSG_2",
            "sourceMetadata": {
                "conversationId": ROOT_ID,
                "rootConversationId": ROOT_ID,
                "stepIndex": 4,
                "contentKind": "CONTENT_KIND_CONVERSATION",
                "tool": {"toolCall": {"id": "tc-2", "name": "send_message"}}
            }
        }),
    );
    env.write_message_in(
        &env.brain,
        CHILD_ID,
        MSG1_ID,
        json!({
            "id": MSG1_ID,
            "sender": ROOT_ID,
            "recipient": CHILD_ID,
            "priority": "MESSAGE_PRIORITY_HIGH",
            "timestamp": "2026-12-20T00:00:00.100Z",
            "renderDetails": {"messageTitle": "Message from Parent Agent"},
            "content": "ASSIGN_MSG_1",
            "sourceMetadata": {
                "conversationId": ROOT_ID,
                "rootConversationId": ROOT_ID,
                "stepIndex": 2,
                "contentKind": "CONTENT_KIND_CONVERSATION",
                "tool": {
                    "conversationId": ROOT_ID,
                    "stepIndex": 2,
                    "toolCall": {
                        "id": "tc-1",
                        "name": "invoke_subagent",
                        "argumentsJson": "{\"Prompt\":\"ASSIGN_MSG_1\"}"
                    }
                }
            },
            "custom_flag": true,
            "api_key": "MSG1_SECRET_KEY",
        }),
    );
    env.write_message_in(
        &env.brain,
        CHILD_ID,
        MSG3_ID,
        json!({
            "id": MSG3_ID,
            "sender": OTHER_ID,
            "recipient": CHILD_ID,
            "priority": "MESSAGE_PRIORITY_HIGH",
            "timestamp": "2026-12-20T00:00:06.100Z",
            "renderDetails": {"messageTitle": "Spoofed Title"},
            "content": "UNVERIFIED_FOREIGN_SECRET",
            "sourceMetadata": {
                "conversationId": OTHER_ID,
                "tool": {
                    "toolCall": {
                        "id": "tc-3",
                        "name": "send_message",
                        "argumentsJson": "{\"Message\":\"UNVERIFIED_ARG_SECRET\"}"
                    }
                }
            }
        }),
    );
    env.write_read_receipts_in(&env.brain, CHILD_ID, json!({MSG1_ID: true}));

    let msgs_out = env.run(&[
        "antigravity",
        "conversation",
        "subagent",
        "messages",
        "--project",
        env.project.to_str().unwrap(),
        "--parent",
        ROOT_ID,
        "--child",
        CHILD_ID,
    ]);
    assert!(msgs_out.status.success());
    let msgs_str = String::from_utf8(msgs_out.stdout).unwrap();
    assert!(!msgs_str.contains("UNVERIFIED_FOREIGN_SECRET"));
    assert!(!msgs_str.contains("UNVERIFIED_ARG_SECRET"));
    assert!(!msgs_str.contains("MSG1_SECRET_KEY"));
    assert!(!msgs_str.contains("Spoofed Title"));
    let msgs_res = &serde_json::from_str::<Value>(&msgs_str).unwrap()["result"];
    assert_eq!(msgs_res["read_state_present"], true);
    assert_eq!(msgs_res["total_messages"], 3);
    let msgs = msgs_res["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["id"], MSG1_ID);
    assert_eq!(msgs[0]["read"], true);
    assert_eq!(msgs[0]["source_tool_name"], "invoke_subagent");
    assert_eq!(msgs[0]["content"], "ASSIGN_MSG_1");
    assert_eq!(msgs[0]["extra_fields"]["custom_flag"], true);
    assert_eq!(
        msgs[0]["extra_fields"]["sourceMetadata"]["tool"]["toolCall"]["argumentsJson"],
        "{\"Prompt\":\"ASSIGN_MSG_1\"}"
    );
    assert_eq!(msgs[0]["excluded_fields"], json!(["api_key"]));
    assert_eq!(msgs[1]["id"], MSG2_ID);
    assert!(msgs[1]["read"].is_null());
    assert_eq!(msgs[1]["source_tool_name"], "send_message");
    assert_eq!(msgs[2]["id"], MSG3_ID);
    assert_eq!(msgs[2]["verified_coordinator"], false);
    assert_eq!(msgs[2]["content_excluded"], true);
    assert!(msgs[2]["content"].is_null());
    assert!(msgs[2]["title"].is_null());
    assert_eq!(
        msgs[2]["excluded_fields"],
        json!(["content", "title", "sourceMetadata.tool.toolCall.argumentsJson"])
    );
}

#[test]
fn nested_grandchild_running_snapshot_explicit_profile_and_negative_cases() {
    let env = TestEnv::new("nested");
    let uris = json!([file_uri(&env.project), "file:///private/var/empty"]);
    env.write_descriptor_in(&env.alt_brain, ROOT_ID, CHILD_ID, uris.clone());
    env.write_descriptor_in(&env.alt_brain, CHILD_ID, GRANDCHILD_ID, uris);
    env.write_transcript_full_in(
        &env.alt_brain,
        GRANDCHILD_ID,
        &[json!({
            "step_index": 0,
            "type": "SYSTEM_MESSAGE",
            "status": "DONE",
            "source": "SYSTEM",
            "created_at": "2026-12-20T00:00:00Z",
            "content": wrapped_sys_msg("2026-12-20T00:00:00Z", ROOT_ID, "ROOT_TO_GC_MSG"),
        })],
    );

    // Explicit --brain profile + nested grandchild + running snapshot.
    let res = env.run_ok(&[
        "antigravity",
        "conversation",
        "subagent",
        "transcript",
        "--brain",
        env.alt_brain.to_str().unwrap(),
        "--project",
        env.project.to_str().unwrap(),
        "--parent",
        CHILD_ID,
        "--child",
        GRANDCHILD_ID,
    ])["result"]
        .clone();
    assert_eq!(res["root"], ROOT_ID);
    assert_eq!(res["parent"], CHILD_ID);
    assert_eq!(res["child"], GRANDCHILD_ID);
    assert_eq!(res["ancestors"], json!([CHILD_ID, ROOT_ID]));
    assert_eq!(res["lifecycle"]["state"], "in_flight");
    assert_eq!(res["steps"][0]["verified_coordinator"], true);
    assert_eq!(res["steps"][0]["content"], "ROOT_TO_GC_MSG");

    // Empty messages directory on child returns empty cleanly.
    let msgs = env.run_ok(&[
        "antigravity",
        "conversation",
        "subagent",
        "messages",
        "--brain",
        env.alt_brain.to_str().unwrap(),
        "--project",
        env.project.to_str().unwrap(),
        "--parent",
        CHILD_ID,
        "--child",
        GRANDCHILD_ID,
    ])["result"]
        .clone();
    assert_eq!(msgs["total_messages"], 0);
    assert_eq!(msgs["read_state_present"], false);

    // Negative: wrong project.
    env.run_err(&[
        "antigravity",
        "conversation",
        "subagent",
        "transcript",
        "--brain",
        env.alt_brain.to_str().unwrap(),
        "--project",
        env.other_project.to_str().unwrap(),
        "--parent",
        CHILD_ID,
        "--child",
        GRANDCHILD_ID,
    ]);

    // Negative: skipped direct parent (passing ROOT_ID for GRANDCHILD_ID).
    env.run_err(&[
        "antigravity",
        "conversation",
        "subagent",
        "transcript",
        "--brain",
        env.alt_brain.to_str().unwrap(),
        "--project",
        env.project.to_str().unwrap(),
        "--parent",
        ROOT_ID,
        "--child",
        GRANDCHILD_ID,
    ]);

    // Negative: invalid --limit 0.
    env.run_err(&[
        "antigravity",
        "conversation",
        "subagent",
        "transcript",
        "--brain",
        env.alt_brain.to_str().unwrap(),
        "--project",
        env.project.to_str().unwrap(),
        "--parent",
        CHILD_ID,
        "--child",
        GRANDCHILD_ID,
        "--limit",
        "0",
    ]);

    // Negative: symlinked --brain and symlinked transcript_full.jsonl.
    let brain_link = env.dir.join("brain_link");
    symlink(&env.alt_brain, &brain_link).unwrap();
    env.run_err(&[
        "antigravity",
        "conversation",
        "subagent",
        "transcript",
        "--brain",
        brain_link.to_str().unwrap(),
        "--project",
        env.project.to_str().unwrap(),
        "--parent",
        CHILD_ID,
        "--child",
        GRANDCHILD_ID,
    ]);

    let tf_path = env
        .alt_brain
        .join(GRANDCHILD_ID)
        .join(".system_generated")
        .join("logs")
        .join("transcript_full.jsonl");
    let tf_real = env.dir.join("real_tf.jsonl");
    fs::rename(&tf_path, &tf_real).unwrap();
    symlink(&tf_real, &tf_path).unwrap();
    env.run_err(&[
        "antigravity",
        "conversation",
        "subagent",
        "transcript",
        "--brain",
        env.alt_brain.to_str().unwrap(),
        "--project",
        env.project.to_str().unwrap(),
        "--parent",
        CHILD_ID,
        "--child",
        GRANDCHILD_ID,
    ]);
    fs::remove_file(&tf_path).unwrap();

    // Negative: malformed JSONL fails closed.
    fs::write(&tf_path, "{bad json\n").unwrap();
    env.run_err(&[
        "antigravity",
        "conversation",
        "subagent",
        "transcript",
        "--brain",
        env.alt_brain.to_str().unwrap(),
        "--project",
        env.project.to_str().unwrap(),
        "--parent",
        CHILD_ID,
        "--child",
        GRANDCHILD_ID,
    ]);
}

#[test]
fn root_transcript_scopes_via_session_list_and_rejects_children_symlinks_and_foreign_homes() {
    let env = TestEnv::new("root_transcript");
    let other_home = env.dir.join("other_home");
    let other_brain = other_home.join(".gemini").join("antigravity-cli").join("brain");
    fs::create_dir_all(&other_brain).unwrap();
    let rpc_log = env.dir.join("acp_rpc.jsonl");

    let listed_sessions = json!([
        {"sessionId": ROOT_ID, "cwd": env.project.to_str().unwrap()},
        {"sessionId": OTHER_ID, "cwd": env.other_project.to_str().unwrap()},
    ])
    .to_string();
    let fake_agy = env.bin_dir.join("agy");
    let script = format!(
        r#"#!/usr/bin/python3 -u
import json, os, sys
if len(sys.argv) >= 2 and sys.argv[1] == "--version":
    print("{TARGET_VERSION}")
    sys.exit(0)
if len(sys.argv) < 2 or sys.argv[1] != "acp":
    sys.exit(2)
home = os.environ.get("HOME")
expected_home = {expected_home:?}
log_path = {log_path:?}
listed = {listed}
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    with open(log_path, "a") as f:
        f.write(json.dumps({{"method": method, "home": home}}) + "\n")
    if method == "initialize":
        resp = {{
            "protocolVersion": 1,
            "agentInfo": {{"name": "Antigravity ACP Server", "version": "{TARGET_VERSION}"}},
            "agentCapabilities": {{"sessionCapabilities": {{"list": {{}}, "load": {{}}, "resume": {{}}}}}},
        }}
    elif method == "session/list":
        sessions = listed if home == expected_home else []
        resp = {{"sessions": sessions}}
    else:
        sys.stdout.write(json.dumps({{"jsonrpc": "2.0", "id": msg["id"], "error": {{"code": -32601, "message": "unexpected method"}}}}) + "\n")
        sys.stdout.flush()
        continue
    sys.stdout.write(json.dumps({{"jsonrpc": "2.0", "id": msg["id"], "result": resp}}) + "\n")
    sys.stdout.flush()
"#,
        expected_home = env.home.to_str().unwrap(),
        log_path = rpc_log.to_str().unwrap(),
        listed = listed_sessions,
    );
    fs::write(&fake_agy, script).unwrap();
    let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
    perms.set_mode(0o700);
    fs::set_permissions(&fake_agy, perms).unwrap();

    env.write_transcript_full_in(
        &env.brain,
        ROOT_ID,
        &[
            json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "status": "DONE",
                "source": "USER_EXPLICIT",
                "created_at": "2026-12-20T00:00:00Z",
                "content": "<USER_REQUEST>\nROOT_PROMPT\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nCTX_SECRET\n</ADDITIONAL_METADATA>",
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "source": "MODEL",
                "created_at": "2026-12-20T00:00:01Z",
                "model": "gemini-4-hydrogen",
                "thinking": "ROOT_HIDDEN_THOUGHT",
                "content": "ROOT_STEP_1",
                "tool_calls": [{"id": "tc-1", "name": "read_file", "args": {"Path": "/tmp/a"}}],
            }),
            json!({
                "step_index": 2,
                "type": "GENERIC",
                "status": "DONE",
                "source": "MODEL",
                "created_at": "2026-12-20T00:00:02Z",
                "content": "ROOT_FILE_BODY",
            }),
            json!({
                "step_index": 3,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "source": "SYSTEM",
                "created_at": "2026-12-20T00:00:03Z",
                "content": wrapped_sys_msg("2026-12-20T00:00:03Z", "system", "ROOT_SYS_HIDDEN"),
            }),
            json!({
                "step_index": 4,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "source": "MODEL",
                "created_at": "2026-12-20T00:00:04Z",
                "model": "gemini-4-hydrogen",
                "content": "ROOT_FINAL",
            }),
        ],
    );
    env.write_descriptor_in(
        &env.brain,
        ROOT_ID,
        CHILD_ID,
        json!([format!("file://{}", env.project.display())]),
    );
    env.write_transcript_full_in(
        &env.brain,
        CHILD_ID,
        &[json!({
            "step_index": 0,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "source": "MODEL",
            "created_at": "2026-12-20T00:00:04Z",
            "content": "CHILD_SECRET_BODY",
        })],
    );
    env.write_transcript_full_in(
        &env.brain,
        OTHER_ID,
        &[json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "status": "DONE",
            "source": "USER_EXPLICIT",
            "created_at": "2026-12-20T00:00:00Z",
            "content": "OTHER_PROJECT_SECRET",
        })],
    );
    env.write_transcript_full_in(
        &other_brain,
        ROOT_ID,
        &[json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "status": "DONE",
            "source": "USER_EXPLICIT",
            "created_at": "2026-12-20T00:00:00Z",
            "content": "OTHER_HOME_SECRET",
        })],
    );

    let full = env.run_ok(&[
        "antigravity",
        "conversation",
        "transcript",
        "--project",
        env.project.to_str().unwrap(),
        "--session",
        ROOT_ID,
    ]);
    assert_eq!(full["meta"]["binding"], "session.transcript");
    assert_eq!(full["meta"]["implementation"], "agy-files");
    let raw_full = serde_json::to_string(&full).unwrap();
    for secret in ["CTX_SECRET", "ROOT_HIDDEN_THOUGHT", "ROOT_SYS_HIDDEN", "CHILD_SECRET_BODY"] {
        assert!(!raw_full.contains(secret), "leaked {secret}");
    }
    let res = &full["result"];
    assert_eq!(res["project"], env.project.to_str().unwrap());
    assert_eq!(res["session"], ROOT_ID);
    assert_eq!(res["lifecycle"]["state"], "completed");
    assert_eq!(res["total_steps"], 5);
    assert_eq!(res["steps"][0]["content"], "ROOT_PROMPT");
    assert_eq!(res["steps"][0]["excluded_fields"], json!(["additional_metadata"]));
    assert_eq!(res["steps"][1]["has_thinking"], true);
    assert_eq!(res["steps"][1]["excluded_fields"], json!(["thinking"]));
    assert_eq!(res["steps"][2]["content"], "ROOT_FILE_BODY");
    assert_eq!(res["steps"][3]["verified_coordinator"], false);
    assert_eq!(res["steps"][3]["sender"], "system");
    assert!(res["steps"][3]["content"].is_null());
    assert_eq!(res["steps"][3]["excluded_fields"], json!(["content"]));

    // Only initialize + session/list were invoked on ACP (no session/load or session/resume).
    let methods: Vec<String> = fs::read_to_string(&rpc_log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["method"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(methods, vec!["initialize", "session/list"]);

    // Pagination reassembly.
    let mut combined = Vec::new();
    let mut offset = 0usize;
    loop {
        let offset_s = offset.to_string();
        let page = env.run_ok(&[
            "antigravity",
            "conversation",
            "transcript",
            "--project",
            env.project.to_str().unwrap(),
            "--session",
            ROOT_ID,
            "--offset",
            &offset_s,
            "--limit",
            "2",
        ])["result"]
            .clone();
        combined.extend(page["steps"].as_array().unwrap().clone());
        if !page["has_more"].as_bool().unwrap() {
            break;
        }
        offset = page["next_offset"].as_u64().unwrap() as usize;
    }
    assert_eq!(json!(combined), res["steps"]);

    // Negative: wrong project, foreign session, spawned child, unsupported flags, invalid limit.
    env.run_err(&[
        "antigravity",
        "conversation",
        "transcript",
        "--project",
        env.other_project.to_str().unwrap(),
        "--session",
        ROOT_ID,
    ]);
    env.run_err(&[
        "antigravity",
        "conversation",
        "transcript",
        "--project",
        env.project.to_str().unwrap(),
        "--session",
        OTHER_ID,
    ]);
    env.run_err(&[
        "antigravity",
        "conversation",
        "transcript",
        "--project",
        env.project.to_str().unwrap(),
        "--session",
        CHILD_ID,
    ]);
    env.run_err(&[
        "antigravity",
        "conversation",
        "transcript",
        "--brain",
        env.brain.to_str().unwrap(),
        "--project",
        env.project.to_str().unwrap(),
        "--session",
        ROOT_ID,
    ]);
    env.run_err(&[
        "antigravity",
        "conversation",
        "transcript",
        "--project",
        env.project.to_str().unwrap(),
        "--session",
        ROOT_ID,
        "--limit",
        "0",
    ]);

    // Negative: unrelated HOME fails closed even when brain/ROOT_ID exists under it.
    let foreign_out = Command::new(env!("CARGO_BIN_EXE_harnctl"))
        .args([
            "antigravity",
            "conversation",
            "transcript",
            "--project",
            env.project.to_str().unwrap(),
            "--session",
            ROOT_ID,
        ])
        .env("PATH", &env.bin_dir)
        .env("HOME", &other_home)
        .output()
        .unwrap();
    assert!(!foreign_out.status.success());
    assert!(foreign_out.stdout.is_empty());

    // Negative: symlinked HOME, symlinked --project, symlinked transcript_full.jsonl.
    let home_link = env.dir.join("home_link");
    symlink(&env.home, &home_link).unwrap();
    let home_link_out = Command::new(env!("CARGO_BIN_EXE_harnctl"))
        .args([
            "antigravity",
            "conversation",
            "transcript",
            "--project",
            env.project.to_str().unwrap(),
            "--session",
            ROOT_ID,
        ])
        .env("PATH", &env.bin_dir)
        .env("HOME", &home_link)
        .output()
        .unwrap();
    assert!(!home_link_out.status.success());
    assert!(home_link_out.stdout.is_empty());

    let proj_link = env.dir.join("proj_link");
    symlink(&env.project, &proj_link).unwrap();
    env.run_err(&[
        "antigravity",
        "conversation",
        "transcript",
        "--project",
        proj_link.to_str().unwrap(),
        "--session",
        ROOT_ID,
    ]);

    let root_tf = env
        .brain
        .join(ROOT_ID)
        .join(".system_generated")
        .join("logs")
        .join("transcript_full.jsonl");
    let root_tf_real = env.dir.join("root_tf_real.jsonl");
    fs::rename(&root_tf, &root_tf_real).unwrap();
    symlink(&root_tf_real, &root_tf).unwrap();
    env.run_err(&[
        "antigravity",
        "conversation",
        "transcript",
        "--project",
        env.project.to_str().unwrap(),
        "--session",
        ROOT_ID,
    ]);
    fs::remove_file(&root_tf).unwrap();
    fs::write(&root_tf, "{bad json\n").unwrap();
    env.run_err(&[
        "antigravity",
        "conversation",
        "transcript",
        "--project",
        env.project.to_str().unwrap(),
        "--session",
        ROOT_ID,
    ]);
}
