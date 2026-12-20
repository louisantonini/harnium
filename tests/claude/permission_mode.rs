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
) -> thread::JoinHandle<Vec<String>>
where
    F: Fn(&str) -> Value + Send + 'static,
{
    let listener = UnixListener::bind(socket_path).unwrap();
    let rev = revision.to_owned();
    thread::spawn(move || {
        let mut declarations = Vec::new();
        let Ok((stream, _)) = listener.accept() else {
            return declarations;
        };
        let Ok(mut ws) = accept(stream) else {
            return declarations;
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
                        let val = handler(&decl);
                        declarations.push(decl);
                        json!({"id": id, "result": {"result": {"value": val}}})
                    }
                }
                _ => json!({"id": id, "error": {"message": "unexpected method"}}),
            };
            if ws.send(Message::text(reply.to_string())).is_err() {
                break;
            }
        }
        declarations
    })
}

fn sample_payload(mode: &str, known: bool) -> Value {
    json!({
        "mode": mode,
        "mode_known": known,
        "mode_status": if known { "known" } else { "unknown" },
        "pre_plan_mode": if mode == "plan" { json!("default") } else { Value::Null },
        "settings_default_mode": null,
        "bypass_available": false,
        "auto_mode_available": true,
        "auto_classifier_available": true,
        "remote_mode": false,
        "rule_counts": {
            "allow": 1,
            "deny": 0,
            "ask": 0,
            "additional_working_directories": 0,
            "mcp_overrides": 0,
        },
        "rules": {
            "allow": {"userSettings": ["Read"]},
            "deny": {},
            "ask": {},
        },
        "additional_working_directories": {},
        "mcp_overrides": {},
        "pending_approval_prompt": false,
        "pending_sandbox_request": false,
        "sandbox_request": null,
        "extra_context": {},
        "omitted_fields": [],
        "turn_active": false,
        "overlay_active": false,
    })
}

#[test]
fn discovery_exposes_read_only_permission_mode_operation() {
    let dir = temp_dir("cl-perm-disc");
    write_fake_claude(&dir, "2.1.332");
    let out = run_harnctl(&dir, &["bindings"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let op = &doc["result"]["interfaces"]["runtime"]["permission.mode"];
    assert_eq!(op["implemented"], true);
    assert_eq!(op["available"], Value::Null);
    assert_eq!(op["command"], "runtime inspect permission.mode");
    assert_eq!(op["contract"]["effect"], "read");
    let inputs = op["contract"]["inputs"].as_array().unwrap();
    let socket = inputs.iter().find(|i| i["name"] == "socket").unwrap();
    assert_eq!(socket["required"], true);
    let instance = inputs.iter().find(|i| i["name"] == "instance").unwrap();
    assert_eq!(instance["required"], false);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inspects_known_permission_mode_and_is_strictly_read_only() {
    let dir = temp_dir("cl-perm-known");
    write_fake_claude(&dir, "2.1.332");
    let sock = dir.join("i.sock");
    let server = spawn_mock_inspector(&sock, "2.1.332", 4242, |_| sample_payload("plan", true));

    let out = run_harnctl(
        &dir,
        &["runtime", "inspect", "permission.mode", "--socket", sock.to_str().unwrap()],
    );
    let decls = server.join().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(decls.len(), 1);
    assert!(
        !decls[0].contains("setState"),
        "permission_mode inspector script must remain strictly read-only"
    );

    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["meta"]["harness"], "claude");
    assert_eq!(doc["meta"]["binding"], "permission.mode");
    assert_eq!(doc["meta"]["implementation"], "inspector");
    assert_eq!(doc["meta"]["outcome"], "observed");
    assert_eq!(doc["result"]["mode"], "plan");
    assert_eq!(doc["result"]["mode_known"], true);
    assert_eq!(doc["result"]["mode_status"], "known");
    assert_eq!(doc["result"]["pre_plan_mode"], "default");
    assert_eq!(doc["result"]["rule_counts"]["allow"], 1);
    assert_eq!(doc["result"]["rules"]["allow"], json!({"userSettings": ["Read"]}));
    assert_eq!(doc["result"]["additional_working_directories"], json!({}));
    assert_eq!(doc["result"]["mcp_overrides"], json!({}));
    assert_eq!(doc["result"]["sandbox_request"], Value::Null);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn handles_unknown_permission_mode_explicitly() {
    let dir = temp_dir("cl-perm-unknown");
    write_fake_claude(&dir, "2.1.332");
    let sock = dir.join("i.sock");
    let server = spawn_mock_inspector(&sock, "2.1.332", 4242, |_| {
        sample_payload("futureCustomMode", false)
    });

    let out = run_harnctl(
        &dir,
        &["runtime", "inspect", "permission.mode", "--socket", sock.to_str().unwrap()],
    );
    let _ = server.join().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["meta"]["outcome"], "observed");
    assert_eq!(doc["result"]["mode"], "futureCustomMode");
    assert_eq!(doc["result"]["mode_known"], false);
    assert_eq!(doc["result"]["mode_status"], "unknown");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fails_closed_on_ambiguous_or_inconsistent_state() {
    for (label, payload, expected_err) in [
        (
            "ambiguous_ui",
            json!({"error": "ambiguous or missing interactive session state"}),
            "ambiguous or missing interactive session state",
        ),
        (
            "ambiguous_prompts",
            json!({"error": "ambiguous pending tool permission prompts"}),
            "ambiguous pending tool permission prompts",
        ),
        (
            "inconsistent_known_flag",
            {
                let mut p = sample_payload("plan", true);
                p["mode_known"] = json!(false);
                p["mode_status"] = json!("unknown");
                p
            },
            "inconsistent permission mode classification",
        ),
    ] {
        let dir = temp_dir(&format!("cl-perm-{label}"));
        write_fake_claude(&dir, "2.1.332");
        let sock = dir.join("i.sock");
        let server = spawn_mock_inspector(&sock, "2.1.332", 4242, move |_| payload.clone());

        let out = run_harnctl(
            &dir,
            &["runtime", "inspect", "permission.mode", "--socket", sock.to_str().unwrap()],
        );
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
    let dir = temp_dir("cl-perm-rev");
    write_fake_claude(&dir, "2.1.332");
    let sock = dir.join("i.sock");
    let server = spawn_mock_inspector(&sock, "2.1.999", 4242, |_| sample_payload("default", true));
    let out = run_harnctl(
        &dir,
        &["runtime", "inspect", "permission.mode", "--socket", sock.to_str().unwrap()],
    );
    let _ = server.join().unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("missing or unsupported launch revision")
    );
    let _ = fs::remove_dir_all(&dir);

    // 2. Unsupported installed Claude version
    let dir = temp_dir("cl-perm-ver");
    write_fake_claude(&dir, "2.1.300");
    let sock = dir.join("i.sock");
    let out = run_harnctl(
        &dir,
        &["runtime", "inspect", "permission.mode", "--socket", sock.to_str().unwrap()],
    );
    assert!(!out.status.success());
    let _ = fs::remove_dir_all(&dir);

    // 3. Non-private socket directory
    let dir = temp_dir("cl-perm-mode");
    write_fake_claude(&dir, "2.1.332");
    let pub_dir = dir.join("pub");
    fs::create_dir(&pub_dir).unwrap();
    fs::set_permissions(&pub_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let sock = pub_dir.join("i.sock");
    let out = run_harnctl(
        &dir,
        &["runtime", "inspect", "permission.mode", "--socket", sock.to_str().unwrap()],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("0700"));
    let _ = fs::remove_dir_all(&dir);

    // 4. Missing --socket
    let dir = temp_dir("cl-perm-nosock");
    write_fake_claude(&dir, "2.1.332");
    let out = run_harnctl(&dir, &["runtime", "inspect", "permission.mode"]);
    assert!(!out.status.success());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn discovery_exposes_typed_cli_permissions_without_bypass() {
    let dir = temp_dir("cl-perm-cli-disc");
    write_fake_claude(&dir, "2.1.332");
    let out = run_harnctl(&dir, &["bindings"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let op = &doc["result"]["interfaces"]["cli"]["cli.permissions"];
    assert_eq!(op["implemented"], true);
    assert_eq!(op["available"], true);
    assert_eq!(op["command"], "cli launch");
    assert_eq!(op["parameter"], "permission-mode");

    let launch_inputs = doc["result"]["interfaces"]["cli"]["launch"]["contract"]["inputs"]
        .as_array()
        .unwrap();
    let mode_input = launch_inputs
        .iter()
        .find(|i| i["name"] == "permission-mode")
        .expect("permission-mode input");
    assert_eq!(mode_input["required"], false);
    let choices: Vec<&str> = mode_input["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        choices,
        ["default", "manual", "acceptEdits", "plan", "auto", "dontAsk"]
    );
    assert!(!choices.contains(&"bypassPermissions"));

    // Bypass operations are not exposed.
    assert!(
        doc["result"]["interfaces"]["cli"]
            .get("cli.permissions.bypass")
            .is_none()
    );
    assert!(
        doc["result"]["interfaces"]["cli"]
            .get("cli.permissions.enable-bypass")
            .is_none()
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn typed_permission_mode_launch_forwards_and_fails_closed_before_exec() {
    let dir = temp_dir("cl-perm-cli-launch");
    let log = dir.join("argv.log");
    let script = dir.join("claude");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '2.1.332 (Claude Code)'; exit 0; fi\nprintf '%s\\n' \"$@\" > \"{}\"\nexit 0\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

    // Positive: typed --permission-mode forwards and records cli.permissions in trace.
    let out = run_harnctl(
        &dir,
        &[
            "--trace",
            "cli",
            "launch",
            "--permission-mode",
            "plan",
            "--",
            "-p",
            "probe",
        ],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let recorded: Vec<String> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(recorded, ["--permission-mode", "plan", "-p", "probe"]);
    let trace: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(trace["binding"], "launch");
    assert_eq!(trace["controls"], json!(["cli.permissions"]));

    // Negative: bypass, invalid values, duplicates, and conflicts fail closed before exec.
    for bad in [
        &["launch"][..],
        &["cli", "launch", "--permission-mode", "bypassPermissions"][..],
        &["cli", "launch", "--permission-mode", "bogus"][..],
        &[
            "cli",
            "launch",
            "--permission-mode",
            "plan",
            "--permission-mode",
            "acceptEdits",
        ][..],
        &[
            "cli",
            "launch",
            "--permission-mode",
            "plan",
            "--",
            "--permission-mode",
            "acceptEdits",
        ][..],
        &[
            "cli",
            "launch",
            "--permission-mode",
            "plan",
            "--",
            "--permission-mode=acceptEdits",
        ][..],
        &[
            "cli",
            "launch",
            "--permission-mode",
            "plan",
            "--",
            "--dangerously-skip-permissions",
        ][..],
        &[
            "cli",
            "launch",
            "--permission-mode",
            "plan",
            "--",
            "--allow-dangerously-skip-permissions",
        ][..],
        &[
            "cli",
            "launch",
            "--tools",
            "Read",
            "--permission-mode",
            "acceptEdits",
        ][..],
        &[
            "cli",
            "launch",
            "--disallowed-tools",
            "Bash",
            "--permission-mode",
            "auto",
        ][..],
    ] {
        let _ = fs::remove_file(&log);
        let res = run_harnctl(&dir, bad);
        assert!(!res.status.success(), "{bad:?} should fail closed");
        assert!(
            !log.exists(),
            "{bad:?} should not have executed claude before failing"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn permission_mode_js_preserves_rules_dirs_overrides_and_sandbox_request() {
    let dir = temp_dir("cl-perm-js");
    let script = include_str!("../../src/harnesses/claude/bindings/conversation/permission_mode.js");
    let harness = r#"
const assert = require("assert");
const fs = require("fs");
const readPerm = new Function(`return (${fs.readFileSync(process.argv[1], "utf8")}).call(this);`);
const node = {
    memoizedProps: {
        session: {},
        messageQueue: {},
        promptMounted: true,
        turn: { getSnapshot: () => ({ isQueryActive: false, isLoading: false }) },
        store: {
            getState: () => ({
                toolPermissionContext: {
                    mode: "default",
                    alwaysAllowRules: { userSettings: ["Read"], cliArg: ["Glob"] },
                    alwaysDenyRules: { projectSettings: ["Bash(rm:*)"] },
                    alwaysAskRules: { userSettings: ["Write"] },
                    additionalWorkingDirectories: new Map([["/tmp/extra", { path: "/tmp/extra", source: "cliArg" }]]),
                    mcpPermissionModeOverrides: { myMcp: "auto" },
                    isBypassPermissionsModeAvailable: false,
                    isAutoModeAvailable: true,
                    canAutoClassifierRun: true,
                    isRemoteMode: false,
                    chromeHostToolAsksEnabled: true,
                },
                pendingSandboxRequest: { host: "example.invalid", port: 443 },
                activeOverlays: new Set(),
            }),
        },
    },
    child: null,
    sibling: null,
};
const out = readPerm.call({ container: { current: node } });
assert.deepStrictEqual(out.rules, {
    allow: { userSettings: ["Read"], cliArg: ["Glob"] },
    deny: { projectSettings: ["Bash(rm:*)"] },
    ask: { userSettings: ["Write"] },
});
assert.deepStrictEqual(out.rule_counts, {
    allow: 2,
    deny: 1,
    ask: 1,
    additional_working_directories: 1,
    mcp_overrides: 1,
});
assert.deepStrictEqual(out.additional_working_directories, {
    "/tmp/extra": { path: "/tmp/extra", source: "cliArg" },
});
assert.deepStrictEqual(out.mcp_overrides, { myMcp: "auto" });
assert.strictEqual(out.pending_sandbox_request, true);
assert.deepStrictEqual(out.sandbox_request, { host: "example.invalid", port: 443 });
assert.deepStrictEqual(out.extra_context, { chromeHostToolAsksEnabled: true });
"#;
    let p_path = dir.join("permission_mode.js");
    fs::write(&p_path, script).unwrap();
    let out = Command::new("node")
        .arg("-e")
        .arg(harness)
        .arg(&p_path)
        .current_dir(&dir)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", &dir)
        .env("TMPDIR", &dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "node failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}
