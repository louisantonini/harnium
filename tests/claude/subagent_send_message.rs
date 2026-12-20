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

fn write_fake_claude(dir: &Path, version: &str, agents_json: Option<&str>) {
    let script = dir.join("claude");
    let agents_block = match agents_json {
        Some(payload) => format!("if [ \"$1\" = \"agents\" ]; then /bin/cat <<'EOF'\n{payload}\nEOF\nexit 0; fi\n"),
        None => String::new(),
    };
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version} (Claude Code)'; exit 0; fi\n{agents_block}exit 99\n"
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

fn spawn_mock_global_inspector<F>(
    socket_path: &Path,
    revision: &str,
    pid: u64,
    handler: F,
) -> thread::JoinHandle<Vec<(String, Value)>>
where
    F: Fn(&str, &Value) -> Value + Send + 'static,
{
    let listener = UnixListener::bind(socket_path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let rev = revision.to_owned();
    thread::spawn(move || {
        let mut calls = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                    break stream;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        return calls;
                    }
                    thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => return calls,
            }
        };
        let Ok(mut ws) = accept(stream) else {
            return calls;
        };
        let mut pending_value = Value::Null;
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
                    } else if expr == "globalThis" {
                        json!({"id": id, "result": {"result": {"objectId": "global-1"}}})
                    } else {
                        json!({"id": id, "error": {"message": "unexpected evaluate"}})
                    }
                }
                "Runtime.callFunctionOn" => {
                    let oid = req["params"]["objectId"].as_str().unwrap_or("");
                    if oid != "global-1" {
                        json!({"id": id, "error": {"message": "unexpected objectId"}})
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
                        pending_value = handler(&decl, &arg);
                        calls.push((decl, arg));
                        json!({"id": id, "result": {"result": {"objectId": "promise-1"}}})
                    }
                }
                "Runtime.awaitPromise" => {
                    json!({"id": id, "result": {"result": {"value": pending_value}}})
                }
                "Runtime.releaseObject" => {
                    json!({"id": id, "result": {}})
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

#[test]
fn discovery_exposes_native_subagent_send_message_and_gates_version() {
    let dir = temp_dir("harnctl-sm-disc");
    write_fake_claude(&dir, "2.1.332", None);

    let out = run_harnctl(&dir, &["bindings"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let op = &doc["result"]["interfaces"]["runtime"]["subagent.send-message"];
    assert_eq!(op["implemented"], true);
    assert_eq!(op["native_member"], "subagent.send-message");
    assert_eq!(op["available"], Value::Null);
    assert_eq!(op["command"], "runtime subagent send-message");
    assert_eq!(op["contract"]["effect"], "submit");

    let inputs = op["contract"]["inputs"].as_array().unwrap();
    for required in ["socket", "session", "agent", "text"] {
        let field = inputs.iter().find(|i| i["name"] == required).unwrap();
        assert_eq!(field["required"], true, "{required}");
    }
    let instance = inputs.iter().find(|i| i["name"] == "instance").unwrap();
    assert_eq!(instance["required"], false);

    write_fake_claude(&dir, "2.1.999", None);
    let mismatched = run_harnctl(&dir, &["bindings"]);
    assert!(mismatched.status.success());
    let mismatch_doc: Value = serde_json::from_slice(&mismatched.stdout).unwrap();
    assert_eq!(mismatch_doc["result"]["version_match"], false);
    assert_eq!(
        mismatch_doc["result"]["interfaces"]["runtime"]["subagent.send-message"]["available"],
        false
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sends_structured_args_returns_accepted_and_never_leaks_text() {
    let dir = temp_dir("harnctl-sm-ok");
    fs::create_dir_all(dir.join("sessions")).unwrap();
    let sid = "11111111-2222-4333-8444-555555555555";
    let aid = "a09ee552199b8e49d";
    let secret = "SECRET_SUBAGENT_PAYLOAD_NEVER_LEAK_42";
    let agents = json!([{
        "pid": 4242,
        "kind": "interactive",
        "sessionId": sid,
        "state": "idle"
    }])
    .to_string();
    write_fake_claude(&dir, "2.1.332", Some(&agents));

    let sock = dir.join("sm.sock");
    let trace_path = dir.join("trace.jsonl");
    fs::write(&trace_path, "").unwrap();
    let trace_flag = format!("--trace={}", trace_path.display());

    let server = spawn_mock_global_inspector(&sock, "2.1.332", 4242, move |decl, arg| {
        assert!(!decl.contains(secret), "user text must not be interpolated");
        assert!(!decl.contains(sid), "session id must not be interpolated");
        assert_eq!(arg["sessionId"], sid);
        assert_eq!(arg["agentId"], aid);
        assert_eq!(arg["text"], secret);
        json!({"accepted": true, "agent_id": aid})
    });

    let out = run_harnctl(
        &dir,
        &[
            &trace_flag,
            "runtime",
            "subagent",
            "send-message",
            "--socket",
            sock.to_str().unwrap(),
            "--instance",
            &format!("interactive:4242:{sid}"),
            "--session",
            sid,
            "--agent",
            aid,
            "--text",
            secret,
        ],
    );
    let calls = server.join().unwrap();
    assert_eq!(calls.len(), 1, "must dispatch exactly once");
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let stdout_str = String::from_utf8_lossy(&out.stdout);
    let stderr_str = String::from_utf8_lossy(&out.stderr);
    let trace_str = fs::read_to_string(&trace_path).unwrap();
    assert!(!stdout_str.contains(secret));
    assert!(!stderr_str.contains(secret));
    assert!(!trace_str.contains(secret));

    let payload: Value = serde_json::from_str(&stdout_str).unwrap();
    assert_eq!(payload["meta"]["harness"], "claude");
    assert_eq!(payload["meta"]["namespace"], "runtime");
    assert_eq!(payload["meta"]["binding"], "subagent.send-message");
    assert_eq!(payload["meta"]["implementation"], "inspector");
    assert_eq!(payload["meta"]["outcome"], "dispatched");
    assert_eq!(payload["result"], json!({"accepted": true, "agent_id": aid}));

    let trace_row: Value = serde_json::from_str(trace_str.trim()).unwrap();
    assert_eq!(trace_row["binding"], "subagent.send-message");
    assert_eq!(trace_row["outcome"], "dispatched");

    // Leading-hyphen --text is accepted as message text without leaking or clap rejection.
    let _ = fs::remove_file(&sock);
    let hyphen_secret = "-SECRET_HYPHEN_PAYLOAD_99";
    let server2 = spawn_mock_global_inspector(&sock, "2.1.332", 4242, move |_, arg| {
        assert_eq!(arg["text"], hyphen_secret);
        json!({"accepted": true, "agent_id": aid})
    });
    let hyphen_out = run_harnctl(
        &dir,
        &[
            "runtime",
            "subagent",
            "send-message",
            "--socket",
            sock.to_str().unwrap(),
            "--session",
            sid,
            "--agent",
            aid,
            "--text",
            hyphen_secret,
        ],
    );
    assert_eq!(server2.join().unwrap().len(), 1);
    assert!(
        hyphen_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&hyphen_out.stderr)
    );
    assert!(!String::from_utf8_lossy(&hyphen_out.stdout).contains(hyphen_secret));
    assert!(!String::from_utf8_lossy(&hyphen_out.stderr).contains(hyphen_secret));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fails_closed_before_dispatch_on_bad_inputs_revision_or_instance() {
    let dir = temp_dir("harnctl-sm-neg1");
    fs::create_dir_all(dir.join("sessions")).unwrap();
    let sid = "11111111-2222-4333-8444-555555555555";
    let other_sid = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    let aid = "a09ee552199b8e49d";
    let agents = json!([
        {"pid": 4242, "kind": "interactive", "sessionId": sid, "state": "idle"},
        {"pid": 9999, "kind": "interactive", "sessionId": other_sid, "state": "idle"}
    ])
    .to_string();
    write_fake_claude(&dir, "2.1.332", Some(&agents));

    let sock = dir.join("neg.sock");
    let server = spawn_mock_global_inspector(&sock, "2.1.999", 4242, |_, _| {
        json!({"accepted": true, "agent_id": "a09ee552199b8e49d"})
    });

    // Wrong revision fails before calling JS function
    let rev_fail = run_harnctl(
        &dir,
        &[
            "runtime",
            "subagent",
            "send-message",
            "--socket",
            sock.to_str().unwrap(),
            "--session",
            sid,
            "--agent",
            aid,
            "--text",
            "SECRET_REV_TEXT",
        ],
    );
    assert!(!rev_fail.status.success());
    assert!(!String::from_utf8_lossy(&rev_fail.stderr).contains("SECRET_REV_TEXT"));
    assert_eq!(server.join().unwrap().len(), 0);

    // Invalid local agent IDs, session UUIDs, empty text, and mismatched --instance fail without touching inspector
    let sock2 = dir.join("unused.sock");
    let bad_instance = format!("interactive:9999:{other_sid}");
    let cases: Vec<Vec<&str>> = vec![
        vec!["--socket", sock2.to_str().unwrap(), "--session", "bad-uuid", "--agent", aid, "--text", "hi"],
        vec!["--socket", sock2.to_str().unwrap(), "--session", sid, "--agent", "main", "--text", "hi"],
        vec!["--socket", sock2.to_str().unwrap(), "--session", sid, "--agent", "default", "--text", "hi"],
        vec!["--socket", sock2.to_str().unwrap(), "--session", sid, "--agent", "*", "--text", "hi"],
        vec!["--socket", sock2.to_str().unwrap(), "--session", sid, "--agent", "peer@team", "--text", "hi"],
        vec!["--socket", sock2.to_str().unwrap(), "--session", sid, "--agent", "../escape", "--text", "hi"],
        vec!["--socket", sock2.to_str().unwrap(), "--session", sid, "--agent", "worker-name", "--text", "hi"],
        vec!["--socket", sock2.to_str().unwrap(), "--session", sid, "--agent", aid, "--text", "   "],
        vec!["--socket", sock2.to_str().unwrap(), "--session", sid, "--agent", aid, "--text", "\n\t "],
        vec![
            "--socket", sock2.to_str().unwrap(),
            "--instance", &bad_instance,
            "--session", sid, "--agent", aid, "--text", "-SECRET_HYPHEN_TEXT",
        ],
    ];
    for extra in cases {
        let mut args = vec!["runtime", "subagent", "send-message"];
        args.extend(extra);
        let out = run_harnctl(&dir, &args);
        assert!(!out.status.success(), "expected failure for {args:?}");
        assert!(out.stdout.is_empty(), "expected empty stdout for {args:?}");
        assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET_HYPHEN_TEXT"));
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_once_without_retry_when_inspector_denies_or_returns_unexpected_shape() {
    let dir = temp_dir("harnctl-sm-neg2");
    let sid = "11111111-2222-4333-8444-555555555555";
    let aid = "a09ee552199b8e49d";
    let secret = "SECRET_DENIED_TEXT_99";
    write_fake_claude(&dir, "2.1.332", None);

    for reply in [
        json!({"error": "target child subagent was stopped"}),
        json!({"accepted": false, "agent_id": aid}),
        json!({"accepted": true, "agent_id": "a1111111111111111"}),
        json!({"ok": true}),
    ] {
        let sock = dir.join("reject.sock");
        let trace_path = dir.join("trace.jsonl");
        fs::write(&trace_path, "").unwrap();
        let trace_flag = format!("--trace={}", trace_path.display());

        let expected = reply.clone();
        let server = spawn_mock_global_inspector(&sock, "2.1.332", 4242, move |_, _| expected.clone());
        let out = run_harnctl(
            &dir,
            &[
                &trace_flag,
                "runtime",
                "subagent",
                "send-message",
                "--socket",
                sock.to_str().unwrap(),
                "--session",
                sid,
                "--agent",
                aid,
                "--text",
                secret,
            ],
        );
        let calls = server.join().unwrap();
        assert_eq!(calls.len(), 1, "must never retry failed submission");
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains(secret));
        let trace_str = fs::read_to_string(&trace_path).unwrap();
        assert!(!trace_str.contains(secret));
        let trace_row: Value = serde_json::from_str(trace_str.trim()).unwrap();
        assert_eq!(trace_row["outcome"], "unknown");
        let _ = fs::remove_file(&sock);
    }

    let _ = fs::remove_dir_all(&dir);
}
