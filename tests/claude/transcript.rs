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
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["agent_id"], child_id);
    assert_eq!(rows[0]["parent_agent_id"], Value::Null);
    assert_eq!(rows[0]["spawn_depth"], 1);
    assert_eq!(rows[0]["finished"], false);
    assert_eq!(rows[0]["stopped_by_user"], true);
    assert_eq!(rows[1]["agent_id"], grandchild_id);
    assert_eq!(rows[1]["parent_agent_id"], child_id);
    assert_eq!(rows[1]["spawn_depth"], 2);
    assert_eq!(rows[1]["finished"], true);
    assert_eq!(rows[1]["stopped_by_user"], false);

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
