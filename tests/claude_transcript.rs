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
