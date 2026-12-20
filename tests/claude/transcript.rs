use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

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
    dir.canonicalize().unwrap()
}

fn harnctl_bin() -> &'static str {
    env!("CARGO_BIN_EXE_harnctl")
}

fn run_transcript(args: &[&str]) -> std::process::Output {
    let bin = temp_dir("claude-revision");
    let cli = bin.join("claude");
    fs::write(
        &cli,
        format!(
            "#!/bin/sh\necho '{} (Claude Code)'\n",
            env!("CLAUDE_REVISION")
        ),
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let result = Command::new(harnctl_bin())
        .args(["claude", "transcript"])
        .args(args)
        .env_clear()
        .env("PATH", &bin)
        .output()
        .unwrap();
    fs::remove_dir_all(bin).unwrap();
    result
}

#[test]
fn transcript_commands_read_isolated_jsonl_and_redact_content() {
    let dir = temp_dir("claude-transcript");
    let transcript = dir.join("session.jsonl");
    let secret_prompt = "SECRET_PROMPT_DO_NOT_EXPOSE";
    let secret_path = "/Users/alice/private/secret.txt";
    let lines = [
        format!(
            r#"{{"type":"user","uuid":"u1","parentUuid":null,"message":{{"content":"{secret_prompt}"}},"origin":{{"kind":"user"}}}}"#
        ),
        r#"{"type":"permission-mode","uuid":"pm1","parentUuid":"u1","permissionMode":"acceptEdits"}"#
            .to_string(),
        format!(
            r#"{{"type":"attachment","uuid":"att1","parentUuid":"pm1","systemPrompt":"{secret_prompt}","path":"{secret_path}"}}"#
        ),
        format!(
            r#"{{"type":"assistant","uuid":"a1","parentUuid":"att1","effort":"high","message":{{"model":"claude-sonnet-4-6","content":"{secret_prompt}"}}}}"#
        ),
        r#"{"type":"user","uuid":"u2","parentUuid":"a1","origin":{"kind":"peer"}}"#.to_string(),
        r#"{"type":"user","uuid":"u3","parentUuid":"a1","origin":{"kind":"user"}}"#.to_string(),
    ];
    fs::write(&transcript, lines.join("\n") + "\n").unwrap();

    let file_arg = transcript.to_str().unwrap();

    let lineage_out = run_transcript(&["message", "lineage", "--file", file_arg]);
    assert!(
        lineage_out.status.success(),
        "lineage failed: {}",
        String::from_utf8_lossy(&lineage_out.stderr)
    );
    let lineage_stdout = String::from_utf8(lineage_out.stdout).unwrap();
    assert!(!lineage_stdout.contains(secret_prompt));
    assert!(!lineage_stdout.contains(secret_path));
    let lineage: Value = serde_json::from_str(&lineage_stdout).unwrap();
    assert_eq!(lineage["result"]["messages"].as_array().unwrap().len(), 6);
    let branches = lineage["result"]["branches"].as_array().unwrap();
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0]["parent_uuid"], "a1");
    assert_eq!(branches[0]["children"], serde_json::json!(["u2", "u3"]));

    let settings_out = run_transcript(&["turn", "settings", "--file", file_arg]);
    assert!(
        settings_out.status.success(),
        "settings failed: {}",
        String::from_utf8_lossy(&settings_out.stderr)
    );
    let settings_stdout = String::from_utf8(settings_out.stdout).unwrap();
    assert!(!settings_stdout.contains(secret_prompt));
    assert!(!settings_stdout.contains(secret_path));
    let settings: Value = serde_json::from_str(&settings_stdout).unwrap();
    let entries = settings["result"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["kind"], "permission-mode");
    assert_eq!(entries[0]["permission_mode"], "acceptEdits");
    assert_eq!(entries[1]["kind"], "attachment");
    assert_eq!(entries[1]["system_prompt_present"], true);
    assert_eq!(entries[2]["kind"], "assistant");
    assert_eq!(entries[2]["model"], "claude-sonnet-4-6");
    assert_eq!(entries[2]["effort"], "high");

    let origin_out = run_transcript(&["message", "origin", "--file", file_arg]);
    assert!(
        origin_out.status.success(),
        "origin failed: {}",
        String::from_utf8_lossy(&origin_out.stderr)
    );
    let origin_stdout = String::from_utf8(origin_out.stdout).unwrap();
    assert!(!origin_stdout.contains(secret_prompt));
    let origin: Value = serde_json::from_str(&origin_stdout).unwrap();
    let origin_entries = origin["result"]["entries"].as_array().unwrap();
    assert_eq!(origin_entries.len(), 3);
    assert_eq!(origin_entries[1]["uuid"], "u2");
    assert_eq!(origin_entries[1]["origin_kind"], "peer");
    assert_eq!(origin_entries[1]["origin"]["kind"], "peer");
    assert_eq!(origin_entries[1]["body_omitted"], false);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn transcript_origin_preserves_peer_fields_and_redacts_body() {
    let dir = temp_dir("claude-transcript-origin");
    let transcript = dir.join("session.jsonl");
    let secret_body = "PEER_BODY_SECRET_DO_NOT_LEAK";
    let line = format!(
        r#"{{"type":"user","uuid":"u1","parentUuid":null,"origin":{{"kind":"peer","from":"peer-alpha","fromMode":"prompting","name":"Peer Alpha","fromSession":"ses_123","senderTaskId":"task_1","verifiedPeerPid":4242,"body":"{secret_body}"}}}}"#
    );
    fs::write(&transcript, line + "\n").unwrap();

    let out = run_transcript(&["message", "origin", "--file", transcript.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!stdout.contains(secret_body));
    let entry = &serde_json::from_str::<Value>(&stdout).unwrap()["result"]["entries"][0];
    assert_eq!(entry["origin_kind"], "peer");
    assert_eq!(entry["body_omitted"], true);
    assert_eq!(entry["origin"]["from"], "peer-alpha");
    assert_eq!(entry["origin"]["fromMode"], "prompting");
    assert_eq!(entry["origin"]["name"], "Peer Alpha");
    assert_eq!(entry["origin"]["fromSession"], "ses_123");
    assert_eq!(entry["origin"]["senderTaskId"], "task_1");
    assert_eq!(entry["origin"]["verifiedPeerPid"], 4242);
    assert!(entry["origin"].get("body").is_none());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn transcript_rejects_missing_file_and_non_regular_paths() {
    let dir = temp_dir("claude-transcript-err");
    let missing = run_transcript(&["message", "lineage"]);
    assert!(!missing.status.success());

    let dir_out = run_transcript(&["message", "lineage", "--file", dir.to_str().unwrap()]);
    assert!(!dir_out.status.success());

    let _ = fs::remove_dir_all(&dir);
}

fn run_transcript_with_config(config: &std::path::Path, args: &[&str]) -> std::process::Output {
    let bin = temp_dir("claude-rev-meta");
    let cli = bin.join("claude");
    fs::write(
        &cli,
        format!("#!/bin/sh\necho '{} (Claude Code)'\n", env!("CLAUDE_REVISION")),
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let result = Command::new(harnctl_bin())
        .args(["claude", "transcript"])
        .args(args)
        .env_clear()
        .env("PATH", &bin)
        .env("CLAUDE_CONFIG_DIR", config)
        .output()
        .unwrap();
    let _ = fs::remove_dir_all(bin);
    result
}

fn encode_test_project(project: &std::path::Path) -> String {
    project
        .to_str()
        .unwrap()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

#[test]
fn subagent_metadata_reads_nested_redacts_and_enforces_scope_and_path_safety() {
    let root = temp_dir("claude-subagent-meta");
    let config = root.join("config");
    let project = root.join("proj_a");
    let other_project = root.join("proj_b");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&other_project).unwrap();

    let sid = "11111111-1111-4111-8111-111111111111";
    let empty_sid = "22222222-2222-4222-8222-222222222222";
    let proj_store = config.join("projects").join(encode_test_project(&project));
    let subagents_dir = proj_store.join(sid).join("subagents");
    fs::create_dir_all(&subagents_dir).unwrap();
    fs::write(proj_store.join(format!("{sid}.jsonl")), "{}\n").unwrap();
    fs::write(proj_store.join(format!("{empty_sid}.jsonl")), "{}\n").unwrap();

    let child_id = "a1111111111111111";
    let grandchild_id = "a2222222222222222";
    let secret_desc = "SECRET_META_DESC_NEVER_EXPOSE";
    let secret_prompt = "SECRET_META_PROMPT_NEVER_EXPOSE";
    fs::write(
        subagents_dir.join(format!("agent-{child_id}.meta.json")),
        format!(
            r#"{{"agentType":"general-purpose","isBuiltIn":true,"description":"{secret_desc}","prompt":"{secret_prompt}","toolUseId":"toolu_p1","spawnDepth":1,"requestShape":"background","requestNonInteractive":true,"model":"claude-opus-5-5","pickedEffortModel":"claude-opus-5-5","stoppedByUser":true}}"#
        ),
    )
    .unwrap();
    fs::write(
        subagents_dir.join(format!("agent-{grandchild_id}.meta.json")),
        format!(
            r#"{{"agentType":"Explore","isBuiltIn":true,"description":"{secret_desc}","toolUseId":"toolu_c1","parentAgentId":"{child_id}","spawnDepth":2,"requestShape":"foreground","requestNonInteractive":true,"model":"claude-opus-5-5","pickedEffortModel":"claude-opus-5-5","finished":true}}"#
        ),
    )
    .unwrap();
    let explicit_false_id = "a3333333333333333";
    fs::write(
        subagents_dir.join(format!("agent-{explicit_false_id}.meta.json")),
        r#"{"agentType":"Explore","spawnDepth":1,"finished":false,"stoppedByUser":false}"#,
    )
    .unwrap();

    let proj_str = project.to_str().unwrap();
    let out = run_transcript_with_config(&config, &["subagent", "metadata", "--project", proj_str, sid]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!stdout.contains(secret_desc));
    assert!(!stdout.contains(secret_prompt));
    let parsed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["meta"]["binding"], "session.subagent.metadata");
    assert_eq!(parsed["meta"]["outcome"], "observed");
    assert_eq!(parsed["result"]["session_id"], sid);
    let rows = parsed["result"]["subagents"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["agent_id"], child_id);
    assert_eq!(rows[0]["parent_agent_id"], Value::Null);
    assert_eq!(rows[0]["spawn_depth"], 1);
    assert_eq!(rows[0]["finished"], Value::Null);
    assert_eq!(rows[0]["stopped_by_user"], true);
    assert_eq!(rows[1]["agent_id"], grandchild_id);
    assert_eq!(rows[1]["parent_agent_id"], child_id);
    assert_eq!(rows[1]["spawn_depth"], 2);
    assert_eq!(rows[1]["finished"], true);
    assert_eq!(rows[1]["stopped_by_user"], Value::Null);
    assert_eq!(rows[2]["agent_id"], explicit_false_id);
    assert_eq!(rows[2]["finished"], false);
    assert_eq!(rows[2]["stopped_by_user"], false);

    // Filter by --agent
    let filtered = run_transcript_with_config(
        &config,
        &["subagent", "metadata", "--project", proj_str, "--agent", grandchild_id, sid],
    );
    assert!(filtered.status.success());
    let f_val: Value = serde_json::from_slice(&filtered.stdout).unwrap();
    assert_eq!(f_val["result"]["subagents"].as_array().unwrap().len(), 1);
    assert_eq!(f_val["result"]["subagents"][0]["agent_id"], grandchild_id);

    // Session without subagents returns empty list when unfiltered, fails when --agent given
    let empty_ok = run_transcript_with_config(&config, &["subagent", "metadata", "--project", proj_str, empty_sid]);
    assert!(empty_ok.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&empty_ok.stdout).unwrap()["result"]["subagents"],
        serde_json::json!([])
    );
    assert!(
        !run_transcript_with_config(
            &config,
            &["subagent", "metadata", "--project", proj_str, "--agent", child_id, empty_sid],
        )
        .status
        .success()
    );

    // Scope & input validation failures
    assert!(
        !run_transcript_with_config(
            &config,
            &["subagent", "metadata", "--project", other_project.to_str().unwrap(), sid],
        )
        .status
        .success()
    );
    assert!(
        !run_transcript_with_config(&config, &["subagent", "metadata", "--project", proj_str, child_id])
            .status
            .success()
    );
    assert!(
        !run_transcript_with_config(
            &config,
            &["subagent", "metadata", "--project", proj_str, "--agent", "../escape", sid],
        )
        .status
        .success()
    );

    // Symlink safety: symlinked .meta.json must fail closed
    let outside = root.join("outside.json");
    fs::write(&outside, r#"{"spawnDepth":1,"finished":true}"#).unwrap();
    let sym_meta = subagents_dir.join("agent-asym1111111111111.meta.json");
    std::os::unix::fs::symlink(&outside, &sym_meta).unwrap();
    assert!(
        !run_transcript_with_config(&config, &["subagent", "metadata", "--project", proj_str, sid])
            .status
            .success()
    );
    assert!(
        !run_transcript_with_config(
            &config,
            &["subagent", "metadata", "--project", proj_str, "--agent", "asym1111111111111", sid],
        )
        .status
        .success()
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn session_messages_preserves_branches_tools_origin_redacts_secrets_and_enforces_bounds() {
    let root = temp_dir("claude-session-messages");
    let config = root.join("config");
    let project = root.join("proj_a");
    let other_project = root.join("proj_b");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&other_project).unwrap();

    let sid = "33333333-3333-4333-8333-333333333333";
    let agent_id = "a3333333333333333";
    let proj_store = config.join("projects").join(encode_test_project(&project));
    let subagents_dir = proj_store.join(sid).join("subagents");
    fs::create_dir_all(&subagents_dir).unwrap();

    let secret_thinking = "SECRET_THINKING_MUST_NOT_LEAK";
    let secret_redacted = "SECRET_REDACTED_THINKING_BLOB";
    let secret_blob = "SECRET_API_REQUEST_BLOB_PROMPT";
    let secret_att = "SECRET_ATTACHMENT_ENV_SNAPSHOT";
    let secret_q = "SECRET_QUEUE_ENQUEUE_CONTENT";
    let secret_tool_key = "SECRET_TOOL_USE_RESULT_API_KEY";
    let secret_nested_sys = "SECRET_NESTED_SYSTEM_PROMPT";
    let secret_extra_cred = "SECRET_EXTRA_AUTH_TOKEN";

    let root_lines = [
        format!(r#"{{"type":"queue-operation","operation":"enqueue","sessionId":"{sid}","timestamp":"2026-12-20T00:00:00Z","content":"{secret_q}"}}"#),
        format!(r#"{{"type":"user","uuid":"ru1","parentUuid":null,"sessionId":"{sid}","timestamp":"2026-12-20T00:00:01Z","isSidechain":false,"version":"2.1.332","gitBranch":"main","cwd":"/tmp/proj","slug":"s-1","todos":["t1"],"extraObj":{{"authToken":"{secret_extra_cred}","safe":1}},"message":{{"role":"user","content":"root-prompt"}}}}"#),
        format!(r#"{{"type":"attachment","uuid":"ratt1","parentUuid":"ru1","sessionId":"{sid}","attachment":{{"type":"environment","secret":"{secret_att}","origin":{{"kind":"peer","from":"p1","body":"{secret_extra_cred}"}}}},"rendered":"{secret_att}"}}"#),
        format!(r#"{{"type":"attachment","uuid":"ratt_clean","parentUuid":"ratt1","sessionId":"{sid}","subtype":"notice","renderedRole":"system"}}"#),
        format!(r#"{{"type":"api-request-blob","sessionId":"{sid}","message":{{"content":"{secret_blob}"}}}}"#),
        format!(r#"{{"type":"api-request-shape","sessionId":"{sid}","shapeHash":"h1"}}"#),
        format!(r#"{{"type":"last-prompt","sessionId":"{sid}","lastPrompt":"{secret_blob}"}}"#),
        format!(r#"{{"type":"cost-state","sessionId":"{sid}","totalCostUSD":0.01}}"#),
        format!(r#"{{"type":"assistant","uuid":"ra1","parentUuid":"ratt_clean","sessionId":"{sid}","effort":"medium","thinkingDisplay":"summarized","thinkingDurationMs":42,"isApiErrorMessage":false,"agentColor":"blue","message":{{"id":"m1","role":"assistant","model":"claude-opus-5-5","usage":{{"input_tokens":10,"output_tokens":5}},"content":[{{"type":"thinking","thinking":"{secret_thinking}","signature":"sig1"}},{{"type":"redacted_thinking","data":"{secret_redacted}"}},{{"type":"thinking","signature":"sig_only"}},{{"type":"tool_use","id":"toolu_p1","name":"Agent","input":{{"prompt":"child-go"}}}}]}}}}"#),
        format!(r#"{{"type":"progress","uuid":"rprog1","parentUuid":"ra1","sessionId":"{sid}","toolUseID":"toolu_p1","parentToolUseID":"toolu_root","data":{{"type":"hook_progress","output":"{secret_att}"}}}}"#),
        format!(r#"{{"type":"user","uuid":"ru2","parentUuid":"ra1","sessionId":"{sid}","sourceToolAssistantUUID":"ra1","toolUseResult":{{"agentId":"{agent_id}","status":"completed","nested":{{"apiKey":"{secret_tool_key}","systemPrompt":"{secret_nested_sys}"}}}},"message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"toolu_p1","content":[{{"type":"text","text":"child-finished"}},{{"type":"thinking","thinking":"{secret_thinking}"}}],"is_error":false}}]}}}}"#),
        format!(r#"{{"type":"system","uuid":"rsys1","parentUuid":"ru2","sessionId":"{sid}","subtype":"compact_boundary","content":[{{"type":"text","text":"compacted"}},{{"secret":"{secret_extra_cred}"}}]}}"#),
        format!(r#"{{"type":"summary","uuid":"rsum1","parentUuid":"rsys1","sessionId":"{sid}","summary":"phase-1","nested":{{"token":"{secret_extra_cred}","keep":true}}}}"#),
        format!(r#"{{"type":"assistant","uuid":"ra2","parentUuid":"rsys1","sessionId":"{sid}","message":{{"id":"m2","role":"assistant","model":"claude-opus-5-5","content":[{{"type":"text","text":"root-done"}}]}}}}"#),
        format!(r#"{{"type":"assistant","uuid":"ra2","parentUuid":"rsys1","sessionId":"{sid}","message":{{"id":"m2_dup","role":"assistant","model":"claude-opus-5-5","content":[{{"type":"text","text":"root-done-dup"}}]}}}}"#),
    ];
    fs::write(proj_store.join(format!("{sid}.jsonl")), root_lines.join("\n") + "\n").unwrap();

    let child_lines = [
        format!(r#"{{"type":"user","uuid":"cu1","parentUuid":null,"sessionId":"{sid}","agentId":"{agent_id}","isSidechain":true,"message":{{"role":"user","content":"child-assign"}}}}"#),
        format!(r#"{{"type":"attachment","uuid":"catt1","parentUuid":"cu1","sessionId":"{sid}","agentId":"{agent_id}","isSidechain":true,"attachment":{{"type":"prompt_snapshot"}},"rendered":"{secret_att}"}}"#),
        format!(r#"{{"type":"assistant","uuid":"ca1","parentUuid":"catt1","sessionId":"{sid}","agentId":"{agent_id}","isSidechain":true,"message":{{"role":"assistant","content":[{{"type":"thinking","thinking":"{secret_thinking}"}},{{"type":"tool_use","id":"toolu_r1","name":"Read","input":{{"file_path":"a.txt"}}}}]}}}}"#),
        format!(r#"{{"type":"user","uuid":"cu2","parentUuid":"ca1","sessionId":"{sid}","agentId":"{agent_id}","isSidechain":true,"message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"toolu_r1","content":"DATA"}}]}}}}"#),
        format!(r#"{{"type":"assistant","uuid":"ca_orphan","parentUuid":"cu2","sessionId":"{sid}","agentId":"{agent_id}","isSidechain":true,"message":{{"role":"assistant","content":[{{"type":"text","text":"ORPHAN_EARLIER_REPLY"}}]}}}}"#),
        format!(r#"{{"type":"user","uuid":"cu_coord","parentUuid":"cu2","sessionId":"{sid}","agentId":"{agent_id}","isSidechain":true,"isMeta":true,"origin":{{"kind":"coordinator","body":"{secret_extra_cred}"}},"message":{{"role":"user","content":"FOLLOWUP_COORD"}}}}"#),
        format!(r#"{{"type":"assistant","uuid":"ca_final","parentUuid":"cu_coord","sessionId":"{sid}","agentId":"{agent_id}","isSidechain":true,"message":{{"role":"assistant","content":[{{"type":"text","text":"FINAL_AFTER_BRANCH"}}]}}}}"#),
    ];
    fs::write(
        subagents_dir.join(format!("agent-{agent_id}.jsonl")),
        child_lines.join("\n") + "\n",
    )
    .unwrap();

    let proj_str = project.to_str().unwrap();

    // 1. Root transcript
    let root_out = run_transcript_with_config(
        &config,
        &["session", "messages", "--project", proj_str, sid],
    );
    assert!(root_out.status.success(), "{}", String::from_utf8_lossy(&root_out.stderr));
    let root_stdout = String::from_utf8(root_out.stdout).unwrap();
    for secret in [
        secret_thinking,
        secret_redacted,
        secret_blob,
        secret_att,
        secret_q,
        secret_tool_key,
        secret_nested_sys,
        secret_extra_cred,
    ] {
        assert!(!root_stdout.contains(secret), "leaked {secret}");
    }
    let root_val: Value = serde_json::from_str(&root_stdout).unwrap();
    assert_eq!(root_val["meta"]["binding"], "session.messages");
    let res = &root_val["result"];
    assert_eq!(res["scope"], "root");
    assert_eq!(res["agent_id"], Value::Null);
    assert_eq!(res["total_lines"], 15);
    assert_eq!(res["total_records"], 11);
    assert_eq!(res["limit"], 500);
    assert_eq!(res["max_limit"], 2000);
    assert_eq!(res["next_offset"], Value::Null);
    assert_eq!(res["truncated"], false);
    assert_eq!(res["truncation_reason"], Value::Null);
    assert_eq!(res["total_excluded"], 4);
    assert_eq!(res["excluded_truncated"], false);
    assert_eq!(res["excluded"].as_array().unwrap().len(), 4);
    assert_eq!(res["excluded"][0]["type"], "api-request-blob");
    assert_eq!(res["excluded"][0]["reason"], "privileged_request_blob");
    assert_eq!(res["excluded"][0]["line"], 5);
    assert_eq!(res["excluded"][1]["type"], "api-request-shape");
    assert_eq!(res["excluded"][2]["type"], "last-prompt");
    assert_eq!(res["excluded"][3]["type"], "cost-state");
    let recs = res["records"].as_array().unwrap();
    assert_eq!(recs[0]["record"]["type"], "queue-operation");
    assert_eq!(recs[0]["record"]["operation"], "enqueue");
    assert!(recs[0]["record"].get("content").is_none());
    assert_eq!(recs[0]["redacted"], true);
    assert_eq!(recs[0]["omitted_fields"], serde_json::json!(["content"]));
    assert_eq!(recs[1]["record"]["version"], "2.1.332");
    assert_eq!(recs[1]["record"]["gitBranch"], "main");
    assert_eq!(recs[1]["record"]["cwd"], "/tmp/proj");
    assert_eq!(recs[1]["record"]["slug"], "s-1");
    assert_eq!(recs[1]["record"]["todos"], serde_json::json!(["t1"]));
    assert_eq!(recs[1]["record"]["extraObj"], serde_json::json!({"safe": 1}));
    assert!(recs[1]["omitted_fields"].as_array().unwrap().contains(&serde_json::json!("extraObj.authToken")));
    assert_eq!(recs[2]["record"]["type"], "attachment");
    assert_eq!(recs[2]["record"]["uuid"], "ratt1");
    assert_eq!(
        recs[2]["record"]["attachment"],
        serde_json::json!({"type": "environment", "origin": {"kind": "peer", "from": "p1"}, "redacted": true})
    );
    assert!(recs[2]["record"].get("rendered").is_none());
    assert_eq!(recs[2]["redacted"], true);
    assert_eq!(recs[3]["record"]["type"], "attachment");
    assert_eq!(recs[3]["record"]["uuid"], "ratt_clean");
    assert_eq!(recs[3]["redacted"], false);
    assert_eq!(recs[3]["omitted_fields"], serde_json::json!([]));
    assert_eq!(recs[3]["record"]["renderedRole"], "system");
    assert_eq!(recs[4]["record"]["isApiErrorMessage"], false);
    assert_eq!(recs[4]["record"]["agentColor"], "blue");
    assert_eq!(recs[4]["record"]["thinkingDisplay"], "summarized");
    assert_eq!(recs[4]["record"]["thinkingDurationMs"], 42);
    assert_eq!(recs[4]["record"]["message"]["usage"]["input_tokens"], 10);
    assert_eq!(recs[4]["record"]["message"]["content"][0], serde_json::json!({"type": "thinking", "redacted": true}));
    assert_eq!(recs[4]["record"]["message"]["content"][1], serde_json::json!({"type": "redacted_thinking", "redacted": true}));
    assert_eq!(recs[4]["record"]["message"]["content"][2], serde_json::json!({"type": "thinking", "redacted": true}));
    assert!(!recs[4]["omitted_fields"].as_array().unwrap().contains(&serde_json::json!("message.content[2].thinking")));
    assert!(recs[4]["omitted_fields"].as_array().unwrap().contains(&serde_json::json!("message.content[2].signature")));
    assert_eq!(recs[4]["record"]["message"]["content"][3]["name"], "Agent");
    assert_eq!(recs[5]["record"]["type"], "progress");
    assert_eq!(recs[5]["record"]["toolUseID"], "toolu_p1");
    assert_eq!(recs[5]["record"]["parentToolUseID"], "toolu_root");
    assert_eq!(recs[5]["record"]["data"], serde_json::json!({"type": "hook_progress", "redacted": true}));
    assert_eq!(recs[5]["omitted_fields"], serde_json::json!(["data.output"]));
    assert_eq!(recs[6]["record"]["sourceToolAssistantUUID"], "ra1");
    assert_eq!(recs[6]["record"]["toolUseResult"]["agentId"], agent_id);
    assert!(recs[6]["record"]["toolUseResult"]["nested"].get("apiKey").is_none());
    assert!(recs[6]["record"]["toolUseResult"]["nested"].get("systemPrompt").is_none());
    assert_eq!(recs[6]["record"]["message"]["content"][0]["content"][1], serde_json::json!({"type": "thinking", "redacted": true}));
    assert_eq!(recs[7]["record"]["type"], "system");
    assert_eq!(recs[7]["record"]["content"], serde_json::json!([{"type": "text", "text": "compacted"}, {}]));
    assert!(recs[7]["omitted_fields"].as_array().unwrap().contains(&serde_json::json!("content[1].secret")));
    // Unrecognized safe record types pass through with recursive redaction
    assert_eq!(recs[8]["record"]["type"], "summary");
    assert_eq!(recs[8]["record"]["summary"], "phase-1");
    assert_eq!(recs[8]["record"]["nested"], serde_json::json!({"keep": true}));
    assert_eq!(recs[8]["redacted"], true);
    assert_eq!(recs[8]["omitted_fields"], serde_json::json!(["nested.token"]));
    // Record multiplicity (duplicate uuid / multiple records under same parentUuid) is preserved
    assert_eq!(recs[9]["record"]["uuid"], "ra2");
    assert_eq!(recs[9]["record"]["message"]["id"], "m2");
    assert_eq!(recs[10]["record"]["uuid"], "ra2");
    assert_eq!(recs[10]["record"]["message"]["id"], "m2_dup");
    assert_eq!(
        res["branches"],
        serde_json::json!([
            {"parent_uuid": "ra1", "children": ["rprog1", "ru2"]},
            {"parent_uuid": "rsys1", "children": ["rsum1", "ra2", "ra2"]}
        ])
    );

    // --type filter cannot bypass excluded record types
    let bypass_attempt = run_transcript_with_config(
        &config,
        &["session", "messages", "--project", proj_str, "--type", "api-request-blob", sid],
    );
    assert!(bypass_attempt.status.success());
    let bypass_res = &serde_json::from_slice::<Value>(&bypass_attempt.stdout).unwrap()["result"];
    assert_eq!(bypass_res["records"], serde_json::json!([]));
    assert_eq!(bypass_res["total_excluded"], 4);

    // 2. Child transcript with branch & orphaned earlier reply
    let child_out = run_transcript_with_config(
        &config,
        &["session", "messages", "--project", proj_str, "--agent", agent_id, sid],
    );
    assert!(child_out.status.success(), "{}", String::from_utf8_lossy(&child_out.stderr));
    let child_stdout = String::from_utf8(child_out.stdout).unwrap();
    for secret in [secret_thinking, secret_att, secret_extra_cred] {
        assert!(!child_stdout.contains(secret), "leaked {secret}");
    }
    let child_res = &serde_json::from_str::<Value>(&child_stdout).unwrap()["result"];
    assert_eq!(child_res["scope"], "subagent");
    assert_eq!(child_res["agent_id"], agent_id);
    assert_eq!(child_res["branches"].as_array().unwrap().len(), 1);
    assert_eq!(child_res["branches"][0]["parent_uuid"], "cu2");
    assert_eq!(
        child_res["branches"][0]["children"],
        serde_json::json!(["ca_orphan", "cu_coord"])
    );
    let crecs = child_res["records"].as_array().unwrap();
    assert_eq!(crecs.len(), 7);
    assert_eq!(crecs[4]["record"]["uuid"], "ca_orphan");
    assert_eq!(crecs[4]["record"]["message"]["content"][0]["text"], "ORPHAN_EARLIER_REPLY");
    assert_eq!(crecs[5]["record"]["uuid"], "cu_coord");
    assert_eq!(crecs[5]["record"]["isMeta"], true);
    assert_eq!(crecs[5]["record"]["origin"]["kind"], "coordinator");
    assert!(crecs[5]["record"]["origin"].get("body").is_none());
    assert_eq!(crecs[5]["redacted"], true);
    assert_eq!(crecs[6]["record"]["uuid"], "ca_final");

    // 3. Pagination & type filter
    let paged = run_transcript_with_config(
        &config,
        &[
            "session", "messages", "--project", proj_str, "--agent", agent_id,
            "--type", "assistant", "--limit", "2", "--offset", "1", sid,
        ],
    );
    assert!(paged.status.success());
    let paged_res = &serde_json::from_slice::<Value>(&paged.stdout).unwrap()["result"];
    assert_eq!(paged_res["total_records"], 3);
    assert_eq!(paged_res["offset"], 1);
    assert_eq!(paged_res["limit"], 2);
    assert_eq!(paged_res["next_offset"], Value::Null);
    assert_eq!(paged_res["truncated"], false);
    assert_eq!(paged_res["truncation_reason"], Value::Null);
    assert_eq!(paged_res["type_filter"], serde_json::json!(["assistant"]));
    let precs = paged_res["records"].as_array().unwrap();
    assert_eq!(precs.len(), 2);
    assert_eq!(precs[0]["record"]["uuid"], "ca_orphan");
    assert_eq!(precs[1]["record"]["uuid"], "ca_final");

    let trunc = run_transcript_with_config(
        &config,
        &["session", "messages", "--project", proj_str, "--agent", agent_id, "--limit", "2", sid],
    );
    assert!(trunc.status.success());
    let trunc_res = &serde_json::from_slice::<Value>(&trunc.stdout).unwrap()["result"];
    assert_eq!(trunc_res["truncated"], true);
    assert_eq!(trunc_res["truncation_reason"], "limit");
    assert_eq!(trunc_res["next_offset"], 2);

    // 4. Negative cases: wrong project, invalid ids, bad args, malformed JSON, sessionId/agentId mismatch, symlinks
    for bad in [
        vec!["session", "messages", "--project", other_project.to_str().unwrap(), sid],
        vec!["session", "messages", "--project", proj_str, "not-a-uuid"],
        vec!["session", "messages", "--project", proj_str, "--agent", "../escape", sid],
        vec!["session", "messages", "--project", proj_str, "--agent", "amissing111", sid],
        vec!["session", "messages", "--project", proj_str, "--limit", "0", sid],
        vec!["session", "messages", "--project", proj_str, "--limit", "2001", sid],
        vec!["session", "messages", "--project", proj_str, "--offset", "abc", sid],
        vec!["session", "messages", "--project", proj_str, "--type", "", sid],
    ] {
        let fail = run_transcript_with_config(&config, &bad);
        assert!(!fail.status.success(), "expected failure for {bad:?}");
        assert!(fail.stdout.is_empty());
    }

    let mismatch_sid = "77777777-7777-4777-8777-777777777777";
    fs::write(
        proj_store.join(format!("{mismatch_sid}.jsonl")),
        format!(r#"{{"type":"user","uuid":"u1","sessionId":"{sid}"}}"#) + "\n",
    )
    .unwrap();
    assert!(
        !run_transcript_with_config(&config, &["session", "messages", "--project", proj_str, mismatch_sid])
            .status
            .success()
    );

    let wrong_agent_id = "awrong1111111111";
    fs::write(
        subagents_dir.join(format!("agent-{wrong_agent_id}.jsonl")),
        format!(r#"{{"type":"user","uuid":"u1","sessionId":"{sid}","agentId":"{agent_id}"}}"#) + "\n",
    )
    .unwrap();
    assert!(
        !run_transcript_with_config(
            &config,
            &["session", "messages", "--project", proj_str, "--agent", wrong_agent_id, sid],
        )
        .status
        .success()
    );

    // Large file > MAX_LINES (50,000) succeeds for bounded --limit instead of hard-failing upfront
    let huge_sid = "88888888-8888-4888-8888-888888888888";
    let mut huge_buf = String::with_capacity(50_005 * 80);
    for i in 0..50_005 {
        huge_buf.push_str(&format!(
            r#"{{"type":"user","uuid":"hu{i}","sessionId":"{huge_sid}"}}"#
        ));
        huge_buf.push('\n');
    }
    fs::write(proj_store.join(format!("{huge_sid}.jsonl")), huge_buf).unwrap();
    let huge_out = run_transcript_with_config(
        &config,
        &["session", "messages", "--project", proj_str, "--limit", "5", "--offset", "0", huge_sid],
    );
    assert!(huge_out.status.success(), "{}", String::from_utf8_lossy(&huge_out.stderr));
    let huge_res = &serde_json::from_slice::<Value>(&huge_out.stdout).unwrap()["result"];
    assert_eq!(huge_res["total_lines"], 50_000);
    assert_eq!(huge_res["total_records"], 50_000);
    assert_eq!(huge_res["records"].as_array().unwrap().len(), 5);
    assert_eq!(huge_res["truncated"], true);
    assert_eq!(huge_res["truncation_reason"], "max_lines");
    assert_eq!(huge_res["next_offset"], 5);

    let bad_sid = "44444444-4444-4444-8444-444444444444";
    fs::write(proj_store.join(format!("{bad_sid}.jsonl")), "{\"type\":\"user\"}\n{broken\n").unwrap();
    assert!(
        !run_transcript_with_config(&config, &["session", "messages", "--project", proj_str, bad_sid])
            .status
            .success()
    );

    let no_type_sid = "55555555-5555-4555-8555-555555555555";
    fs::write(proj_store.join(format!("{no_type_sid}.jsonl")), "{}\n").unwrap();
    assert!(
        !run_transcript_with_config(&config, &["session", "messages", "--project", proj_str, no_type_sid])
            .status
            .success()
    );

    let outside = root.join("outside.jsonl");
    fs::write(&outside, r#"{"type":"user","uuid":"u1","parentUuid":null}"#.to_owned() + "\n").unwrap();
    let sym_agent = "asym2222222222222";
    std::os::unix::fs::symlink(&outside, subagents_dir.join(format!("agent-{sym_agent}.jsonl"))).unwrap();
    assert!(
        !run_transcript_with_config(
            &config,
            &["session", "messages", "--project", proj_str, "--agent", sym_agent, sid],
        )
        .status
        .success()
    );

    let _ = fs::remove_dir_all(&root);
}
