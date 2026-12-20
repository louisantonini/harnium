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

fn run_with_version(version: &str, args: &[&str]) -> std::process::Output {
    let bin = temp_dir("claude-sj-bin");
    let cli = bin.join("claude");
    fs::write(&cli, format!("#!/bin/sh\necho '{version} (Claude Code)'\n")).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let out = Command::new(harnctl_bin())
        .arg("claude")
        .args(args)
        .env_clear()
        .env("PATH", &bin)
        .output()
        .unwrap();
    let _ = fs::remove_dir_all(bin);
    out
}

#[test]
fn stream_json_stop_task_encodes_control_request_and_gates_inputs_and_revision() {
    let out = run_with_version(
        env!("CLAUDE_REVISION"),
        &["stream-json", "stop-task", "req-1", "a1703062d229b42c4"],
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stderr.is_empty());
    let frame: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        frame,
        serde_json::json!({
            "type": "control_request",
            "request_id": "req-1",
            "request": {
                "subtype": "stop_task",
                "task_id": "a1703062d229b42c4"
            }
        })
    );

    for bad in [
        &["stream-json", "stop-task"][..],
        &["stream-json", "stop-task", "req-1"][..],
        &["stream-json", "stop-task", "   ", "a1703062d229b42c4"][..],
        &["stream-json", "stop-task", "req-1", "../escape"][..],
        &["stream-json", "stop-task", "req-1", "-flag"][..],
        &["stream-json", "stop-task", "req-1", "bad id"][..],
    ] {
        let failed = run_with_version(env!("CLAUDE_REVISION"), bad);
        assert!(!failed.status.success(), "expected failure for {bad:?}");
        assert!(failed.stdout.is_empty(), "expected no stdout on failure for {bad:?}");
    }

    let mismatched = run_with_version(
        "2.1.999",
        &["stream-json", "stop-task", "req-1", "a1703062d229b42c4"],
    );
    assert!(!mismatched.status.success());
    assert!(mismatched.stdout.is_empty());

    let caps = run_with_version(env!("CLAUDE_REVISION"), &["bindings"]);
    assert!(caps.status.success());
    let report: Value = serde_json::from_slice(&caps.stdout).unwrap();
    let stop = &report["result"]["interfaces"]["stream-json"]["stop_task"];
    assert_eq!(stop["implemented"], true);
    assert_eq!(stop["native_member"], "stop_task");
    assert_eq!(stop["command"], "stream-json stop-task");
    assert_eq!(stop["contract"]["effect"], "encode");
}

#[test]
fn stream_json_usage_preserves_session_precision_zeroes_unknowns_and_behaviors_toggle() {
    let dir = temp_dir("claude-sj-usage");
    let bin = dir.join("bin");
    let home = dir.join("home");
    let stdin_log = dir.join("stdin.jsonl");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&home).unwrap();

    let cli = bin.join("claude");
    let rev = env!("CLAUDE_REVISION");
    let model_scoped_rows: Vec<Value> = (0..66)
        .map(|i| {
            serde_json::json!({
                "display_name": format!("M-{i}"),
                "utilization": if i == 0 { serde_json::json!(0) } else { serde_json::json!(i as f64 + 0.5) },
                "resets_at": "2030-01-02T00:00:00Z"
            })
        })
        .collect();
    let payload_with_behaviors = serde_json::json!({
        "session": {
            "total_cost_usd": 0.375,
            "total_api_duration_ms": 120,
            "total_duration_ms": 250,
            "total_lines_added": 4,
            "total_lines_removed": 1,
            "model_usage": {"claude-haiku-5-5": {"inputTokens": 12, "costUSD": 0.375}}
        },
        "subscription_type": "max",
        "rate_limits_available": true,
        "rate_limits": {
            "five_hour": {"utilization": 42.5, "resets_at": "2030-01-01T00:00:00Z", "extra_w": "kept"},
            "seven_day": {"utilization": 0, "resets_at": null},
            "model_scoped": model_scoped_rows,
            "extra_usage": {
                "is_enabled": true,
                "monthly_limit": 50000,
                "used_credits": 27140.5,
                "utilization": 54.28,
                "currency": "usd"
            },
            "future_bucket": {"utilization": 3.25}
        },
        "behaviors": {"day": {"request_count": 2, "session_count": 1}}
    });
    let payload_skipped = serde_json::json!({
        "session": payload_with_behaviors["session"],
        "subscription_type": "max",
        "rate_limits_available": true,
        "rate_limits": {
            "five_hour": {"utilization": 42.5, "resets_at": "2030-01-01T00:00:00Z"}
        },
        "behaviors": null
    });

    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo '{rev} (Claude Code)'
  exit 0
fi
BODY=$(cat)
printf '%s\n' "$BODY" > "{log}"
printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"init-0","response":{{}}}}}}\n'
if printf '%s' "$BODY" | grep -q '"skip_behaviors":false'; then
  printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"usage-1","response":{with_b}}}}}\n'
else
  printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"usage-1","response":{skip_b}}}}}\n'
fi
"#,
        log = stdin_log.display(),
        with_b = payload_with_behaviors.to_string().replace('\'', "'\\''"),
        skip_b = payload_skipped.to_string().replace('\'', "'\\''"),
    );
    fs::write(&cli, script).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();

    let run = |args: &[&str]| {
        Command::new(harnctl_bin())
            .arg("claude")
            .args(args)
            .current_dir(&home)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("HOME", &home)
            .env("TMPDIR", &home)
            .env("CLAUDE_CONFIG_DIR", &home)
            .output()
            .unwrap()
    };

    // Default skips behaviors explicitly and preserves absent model_scoped.
    let out1 = run(&["stream-json", "account", "usage", "--project", home.to_str().unwrap()]);
    assert!(out1.status.success(), "{}", String::from_utf8_lossy(&out1.stderr));
    let doc1: Value = serde_json::from_slice(&out1.stdout).unwrap();
    assert_eq!(doc1["result"]["behaviors_skipped"], true);
    assert_eq!(doc1["result"]["behaviors"], Value::Null);
    assert_eq!(doc1["result"]["session"]["total_cost_usd"], 0.375);
    assert_eq!(doc1["result"]["rate_limits"]["five_hour"]["utilization"], 42.5);
    assert!(doc1["result"]["rate_limits"].get("model_scoped").is_none());

    // --include-behaviors sends skip_behaviors:false, preserves >64 rows, 0s, floats, currency, and unknowns.
    let out2 = run(&[
        "stream-json",
        "account",
        "usage",
        "--project",
        home.to_str().unwrap(),
        "--include-behaviors",
    ]);
    assert!(out2.status.success(), "{}", String::from_utf8_lossy(&out2.stderr));
    let doc2: Value = serde_json::from_slice(&out2.stdout).unwrap();
    assert_eq!(doc2["result"]["behaviors_skipped"], false);
    assert_eq!(doc2["result"]["behaviors"]["day"]["request_count"], 2);
    assert_eq!(doc2["result"]["rate_limits"]["seven_day"]["utilization"], 0);
    assert_eq!(doc2["result"]["rate_limits"]["five_hour"]["extra_w"], "kept");
    assert_eq!(doc2["result"]["rate_limits"]["model_scoped"].as_array().unwrap().len(), 66);
    assert_eq!(doc2["result"]["rate_limits"]["model_scoped"][0]["utilization"], 0);
    assert_eq!(doc2["result"]["rate_limits"]["model_scoped"][1]["utilization"], 1.5);
    assert_eq!(doc2["result"]["rate_limits"]["extra_usage"]["used_credits"], 27140.5);
    assert_eq!(doc2["result"]["rate_limits"]["extra_usage"]["utilization"], 54.28);
    assert_eq!(doc2["result"]["rate_limits"]["extra_usage"]["currency"], "usd");
    assert_eq!(doc2["result"]["rate_limits"]["future_bucket"]["utilization"], 3.25);

    let _ = fs::remove_dir_all(&dir);
}
