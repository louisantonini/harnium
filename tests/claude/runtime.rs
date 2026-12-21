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
) -> thread::JoinHandle<Vec<(String, Value)>>
where
    F: Fn(&str, &Value) -> Value + Send + 'static,
{
    let listener = UnixListener::bind(socket_path).unwrap();
    let rev = revision.to_owned();
    thread::spawn(move || {
        let mut calls = Vec::new();
        let Ok((stream, _)) = listener.accept() else {
            return calls;
        };
        let Ok(mut ws) = accept(stream) else {
            return calls;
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
                        let decl = req["params"]["functionDeclaration"]
                            .as_str()
                            .unwrap_or("")
                            .to_owned();
                        let arg = req["params"]["arguments"]
                            .as_array()
                            .and_then(|a| a.first())
                            .and_then(|a| a.get("value"))
                            .cloned()
                            .unwrap_or(Value::Null);
                        let val = handler(&decl, &arg);
                        calls.push((decl, arg));
                        json!({"id": id, "result": {"result": {"value": val}}})
                    }
                }
                _ => json!({"id": id, "error": {"message": "unexpected method"}}),
            };
            if ws.send(Message::text(reply.to_string())).is_err() {
                break;
            }
        }
        calls
    })
}

fn sample_choices(restricted: bool) -> Value {
    json!({
        "known_models": [
            {"alias": "haiku45", "model_id": "claude-haiku-4-5-20251001", "family": "haiku"},
            {"alias": "sonnet46", "model_id": "claude-sonnet-4-6", "family": "sonnet"},
        ],
        "available_models": if restricted { json!(["sonnet", "haiku"]) } else { Value::Null },
        "restricted": restricted,
        "active_model": null,
        "active_model_source": "default",
        "fallback_chain": null,
        "org_default_model": null,
        "env_default_model": null,
        "turn_active": false,
        "overlay_active": false,
    })
}

fn sample_effort(level: Option<&str>, known: Option<bool>, source: &str) -> Value {
    json!({
        "effective": level,
        "effective_known": known,
        "source": source,
        "session_effort_kind": if source == "session" { "level" } else { "inherit" },
        "session_effort_level": if source == "session" { level } else { None },
        "env_effort_level": if source == "env" { level } else { None },
        "settings_default_effort": null,
        "settings_legacy_effort": if source == "settings_legacy" { level } else { None },
        "settings_effort_level": if source == "settings_legacy" { level } else { None },
        "by_model": [],
        "active_model": null,
        "thinking_enabled": true,
        "fast_mode": false,
        "ultracode": false,
        "turn_active": false,
        "overlay_active": false,
    })
}

#[test]
fn discovery_exposes_read_only_model_choices_and_effort_operations() {
    let dir = temp_dir("cl-rt-disc");
    write_fake_claude(&dir, "2.1.332");
    let out = run_harnctl(&dir, &["bindings"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    for (name, cmd) in [
        ("model.choices", "runtime inspect model.choices"),
        ("effort", "runtime inspect effort"),
    ] {
        let op = &doc["result"]["interfaces"]["runtime"][name];
        assert_eq!(op["implemented"], true, "{name}");
        assert_eq!(op["available"], Value::Null, "{name}");
        assert_eq!(op["command"], cmd, "{name}");
        assert_eq!(op["contract"]["effect"], "read", "{name}");
        let inputs = op["contract"]["inputs"].as_array().unwrap();
        let socket = inputs.iter().find(|i| i["name"] == "socket").unwrap();
        assert_eq!(socket["required"], true, "{name}");
        let instance = inputs.iter().find(|i| i["name"] == "instance").unwrap();
        assert_eq!(instance["required"], false, "{name}");
    }

    // Harness help exposes explicit interface prefixes progressively and rejects legacy unprefixed help.
    for (args, expected) in [
        (&["--help"][..], "runtime"),
        (&["cli", "--help"][..], "launch"),
        (&["cli", "auth", "--help"][..], "status"),
        (&["runtime", "--help"][..], "inspect"),
        (&["runtime", "inspect", "--help"][..], "effort"),
        (&["registry", "--help"][..], "session"),
        (&["registry", "session", "--help"][..], "discover"),
        (&["config", "--help"][..], "mcp"),
        (&["config", "mcp", "--help"][..], "get"),
        (&["sdk", "--help"][..], "listSessions"),
        (&["cli", "launch", "--help"][..], "--permission-mode"),
    ] {
        let help = run_harnctl(&dir, args);
        assert!(help.status.success(), "{args:?}: {}", String::from_utf8_lossy(&help.stderr));
        let stdout = String::from_utf8_lossy(&help.stdout);
        assert!(stdout.contains(expected), "{args:?}: {stdout}");
    }
    for legacy in [
        &["launch", "--help"][..],
        &["inspect", "--help"][..],
        &["session", "discover", "--help"][..],
        &["mcp", "get", "--help"][..],
    ] {
        let res = run_harnctl(&dir, legacy);
        assert!(!res.status.success(), "legacy help {legacy:?} must fail");
    }
    for legacy in [
        &["launch"][..],
        &["instances"][..],
        &["auth", "status"][..],
        &["session", "discover"][..],
        &["mcp", "get", "s"][..],
    ] {
        let res = run_harnctl(&dir, legacy);
        assert!(!res.status.success(), "legacy command {legacy:?} must fail");
        assert!(res.stdout.is_empty(), "{legacy:?}");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inspects_model_choices_and_is_strictly_read_only() {
    let dir = temp_dir("cl-rt-choices");
    write_fake_claude(&dir, "2.1.332");
    let sock = dir.join("i.sock");
    let server = spawn_mock_inspector(&sock, "2.1.332", 4242, |_, _| sample_choices(true));

    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "model.choices",
            "--socket",
            sock.to_str().unwrap(),
        ],
    );
    let calls = server.join().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(calls.len(), 1);
    assert!(
        !calls[0].0.contains("setState"),
        "runtime inspector script must remain strictly read-only"
    );
    assert_eq!(calls[0].1, json!({"kind": "model_choices"}));

    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["meta"]["harness"], "claude");
    assert_eq!(doc["meta"]["binding"], "model.choices");
    assert_eq!(doc["meta"]["implementation"], "inspector");
    assert_eq!(doc["meta"]["outcome"], "observed");
    assert_eq!(doc["result"]["restricted"], true);
    assert_eq!(
        doc["result"]["available_models"],
        json!(["sonnet", "haiku"])
    );
    assert_eq!(doc["result"]["known_models"].as_array().unwrap().len(), 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inspects_known_and_unknown_effort_levels() {
    for (label, level, known, source) in [
        ("known", Some("high"), Some(true), "session"),
        ("future", Some("ultra"), Some(false), "env"),
        ("default", None, None, "default"),
    ] {
        let dir = temp_dir(&format!("cl-rt-eff-{label}"));
        write_fake_claude(&dir, "2.1.332");
        let sock = dir.join("i.sock");
        let server = spawn_mock_inspector(&sock, "2.1.332", 4242, move |_, _| {
            sample_effort(level, known, source)
        });

        let out = run_harnctl(
            &dir,
            &["runtime", "inspect", "effort", "--socket", sock.to_str().unwrap()],
        );
        let calls = server.join().unwrap();
        assert!(
            out.status.success(),
            "{label} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(calls.len(), 1);
        assert!(!calls[0].0.contains("setState"));
        assert_eq!(calls[0].1, json!({"kind": "effort"}));

        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["meta"]["binding"], "effort");
        assert_eq!(doc["meta"]["outcome"], "observed");
        assert_eq!(doc["result"]["effective"], json!(level));
        assert_eq!(doc["result"]["effective_known"], json!(known));
        assert_eq!(doc["result"]["source"], source);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn fails_closed_on_ambiguous_or_inconsistent_runtime_payloads() {
    for (label, cmd, payload, expected_err) in [
        (
            "choices_ambiguous",
            "model.choices",
            json!({"error": "ambiguous or missing interactive session state"}),
            "ambiguous or missing interactive session state",
        ),
        (
            "choices_bad_restricted",
            "model.choices",
            {
                let mut p = sample_choices(false);
                p["restricted"] = json!(true);
                p
            },
            "inconsistent model restriction state",
        ),
        (
            "effort_inconsistent_store",
            "effort",
            json!({"error": "inconsistent session effort state"}),
            "inconsistent session effort state",
        ),
        (
            "effort_bad_classification",
            "effort",
            sample_effort(Some("high"), Some(false), "session"),
            "inconsistent effort level classification",
        ),
    ] {
        let dir = temp_dir(&format!("cl-rt-bad-{label}"));
        write_fake_claude(&dir, "2.1.332");
        let sock = dir.join("i.sock");
        let server = spawn_mock_inspector(&sock, "2.1.332", 4242, move |_, _| payload.clone());

        let out = run_harnctl(&dir, &["runtime", "inspect", cmd, "--socket", sock.to_str().unwrap()]);
        let _ = server.join().unwrap();
        assert!(!out.status.success(), "{label} should fail closed");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_err),
            "{label}: expected {expected_err:?} in stderr: {stderr}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn fails_closed_on_socket_identity_and_revision_mismatches() {
    // 1. Wrong launch revision on inspector socket
    let dir = temp_dir("cl-rt-rev");
    write_fake_claude(&dir, "2.1.332");
    let sock = dir.join("i.sock");
    let server = spawn_mock_inspector(&sock, "2.1.999", 4242, |_, _| sample_choices(false));
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "model.choices",
            "--socket",
            sock.to_str().unwrap(),
        ],
    );
    let _ = server.join().unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("missing or unsupported launch revision")
    );
    let _ = fs::remove_dir_all(&dir);

    // 2. Unsupported installed Claude version
    let dir = temp_dir("cl-rt-ver");
    write_fake_claude(&dir, "2.1.300");
    let sock = dir.join("i.sock");
    let out = run_harnctl(
        &dir,
        &["runtime", "inspect", "effort", "--socket", sock.to_str().unwrap()],
    );
    assert!(!out.status.success());
    let _ = fs::remove_dir_all(&dir);

    // 3. Non-private socket directory
    let dir = temp_dir("cl-rt-mode");
    write_fake_claude(&dir, "2.1.332");
    let pub_dir = dir.join("pub");
    fs::create_dir(&pub_dir).unwrap();
    fs::set_permissions(&pub_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let sock = pub_dir.join("i.sock");
    let out = run_harnctl(
        &dir,
        &["runtime", "inspect", "effort", "--socket", sock.to_str().unwrap()],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("0700"));
    let _ = fs::remove_dir_all(&dir);

    // 4. Missing --socket
    let dir = temp_dir("cl-rt-nosock");
    write_fake_claude(&dir, "2.1.332");
    assert!(
        !run_harnctl(&dir, &["runtime", "inspect", "model.choices"])
            .status
            .success()
    );
    assert!(
        !run_harnctl(&dir, &["runtime", "inspect", "effort"])
            .status
            .success()
    );
    assert!(!run_harnctl(&dir, &["inspect", "model.choices"]).status.success());
    assert!(!run_harnctl(&dir, &["inspect", "effort"]).status.success());
    let _ = fs::remove_dir_all(&dir);
}
