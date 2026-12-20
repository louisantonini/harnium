use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tungstenite::{Message, WebSocket};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let dir = PathBuf::from("/tmp").join(format!(
            "hc-th-{prefix}-{}-{n}-{:x}",
            std::process::id(),
            nanos % 0xffff_ffff
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Writes a mock `codex` binary (Python 3 script) that records invocations to `log_file` and
/// emulates `--version`, `app-server --listen stdio://` (`initialize`, `hooks/list`), `exec --json`,
/// and interactive `launch` handoff.
fn write_mock_codex(bin_dir: &Path, log_file: &Path, include_session_flags: bool) {
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

log_file = Path({log_path:?})
args = sys.argv[1:]
with log_file.open("a", encoding="utf-8") as f:
    f.write(json.dumps({{
        "cwd": os.getcwd(),
        "codex_home": os.environ.get("CODEX_HOME"),
        "args": args,
    }}) + "\n")

if args == ["--version"]:
    print("codex-cli 0.179.0")
    sys.exit(0)

if len(args) >= 3 and args[0] == "app-server" and args[1] == "--listen" and args[2] == "stdio://":
    cwd = os.path.realpath(os.getcwd())
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        method = msg.get("method")
        mid = msg.get("id")
        if method == "initialize":
            sys.stdout.write(json.dumps({{
                "id": mid,
                "result": {{
                    "userAgent": "codex/0.179.0",
                    "codexHome": os.environ.get("CODEX_HOME", ""),
                    "platformFamily": "unix",
                    "platformOs": "macos",
                }},
            }}) + "\n")
            sys.stdout.flush()
        elif method == "hooks/list":
            hooks = [
                {{
                    "key": "/tmp/user/config.toml:session_start:0:0",
                    "eventName": "sessionStart",
                    "handlerType": "command",
                    "command": "echo s1",
                    "source": "user",
                    "sourcePath": "/tmp/user/config.toml",
                    "displayOrder": 0,
                    "enabled": True,
                    "currentHash": "sha256:user-wrong-hash",
                    "trustStatus": "untrusted",
                }},
            ]
            if {include_sf}:
                # Parse -c hooks.<Event>=[{{hooks=[{{type="command",command="...",timeout=10}}]}}]
                # Emit sessionFlags hooks matching any requested -c hooks.SessionStart / hooks.UserPromptSubmit
                idx_s = 0
                idx_u = 0
                order = 1
                i = 0
                while i < len(args):
                    if args[i] == "-c" and i + 1 < len(args):
                        kv = args[i + 1]
                        if kv.startswith("hooks.SessionStart="):
                            for seg in kv.split('command="')[1:]:
                                cmd_val = seg.split('",timeout=')[0].replace('\\"', '"').replace('\\\\', '\\')
                                hooks.append({{
                                    "key": f"/<session-flags>/config.toml:session_start:{{idx_s}}:0",
                                    "eventName": "sessionStart",
                                    "handlerType": "command",
                                    "command": cmd_val,
                                    "source": "sessionFlags",
                                    "sourcePath": "/<session-flags>/config.toml",
                                    "displayOrder": order,
                                    "enabled": True,
                                    "currentHash": f"sha256:ss-{{idx_s}}-{{len(cmd_val)}}",
                                    "trustStatus": "untrusted",
                                }})
                                idx_s += 1
                                order += 1
                        elif kv.startswith("hooks.UserPromptSubmit="):
                            for seg in kv.split('command="')[1:]:
                                cmd_val = seg.split('",timeout=')[0].replace('\\"', '"').replace('\\\\', '\\')
                                hooks.append({{
                                    "key": f"/<session-flags>/config.toml:user_prompt_submit:{{idx_u}}:0",
                                    "eventName": "userPromptSubmit",
                                    "handlerType": "command",
                                    "command": cmd_val,
                                    "source": "sessionFlags",
                                    "sourcePath": "/<session-flags>/config.toml",
                                    "displayOrder": order,
                                    "enabled": True,
                                    "currentHash": f"sha256:ups-{{idx_u}}-{{len(cmd_val)}}",
                                    "trustStatus": "untrusted",
                                }})
                                idx_u += 1
                                order += 1
                        i += 2
                        continue
                    i += 1
            sys.stdout.write(json.dumps({{
                "id": mid,
                "result": {{
                    "data": [{{
                        "cwd": cwd,
                        "hooks": hooks,
                        "warnings": [],
                        "errors": [],
                    }}]
                }},
            }}) + "\n")
            sys.stdout.flush()
    sys.exit(0)

if args and args[0] == "exec":
    sys.stdout.write(json.dumps({{"type": "thread.started", "thread_id": "019a-mock-exec"}}) + "\n")
    sys.stdout.write(json.dumps({{"type": "turn.started"}}) + "\n")
    sys.stdout.write(json.dumps({{"type": "item.completed", "item": {{"id": "m1", "type": "agent_message", "text": "ok", "phase": "final_answer"}}}}) + "\n")
    sys.stdout.write(json.dumps({{"type": "turn.completed", "usage": {{"input_tokens": 1, "cached_input_tokens": 0, "output_tokens": 1, "reasoning_output_tokens": 0}}}}) + "\n")
    sys.exit(0)

# Interactive launch handoff mock
print("LAUNCH_OK")
sys.exit(0)
"#,
        log_path = log_file.to_str().unwrap(),
        include_sf = if include_session_flags {
            "True"
        } else {
            "False"
        },
    );
    let bin = bin_dir.join("codex");
    fs::write(&bin, script).expect("write mock codex");
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).expect("chmod mock codex");
}

fn read_invocations(log_file: &Path) -> Vec<Value> {
    if !log_file.exists() {
        return Vec::new();
    }
    fs::read_to_string(log_file)
        .expect("read log")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("parse log entry"))
        .collect()
}

fn run_harnctl(bin_dir: &Path, codex_home: &Path, cwd: &Path, args: &[&str]) -> Output {
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    Command::new(env!("CARGO_BIN_EXE_harnctl"))
        .current_dir(cwd)
        .env("PATH", path)
        .env("CODEX_HOME", codex_home)
        .args(args)
        .output()
        .expect("run harnctl")
}

fn spawn_mock_ws_server<F>(socket_path: &Path, handler: F) -> thread::JoinHandle<()>
where
    F: FnOnce(WebSocket<UnixStream>) + Send + 'static,
{
    let listener = UnixListener::bind(socket_path).expect("bind mock unix socket");
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600)).expect("chmod 0600");
    thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            if let Ok(ws) = tungstenite::accept(stream) {
                handler(ws);
            }
        }
    })
}

fn read_json(ws: &mut WebSocket<UnixStream>) -> Value {
    loop {
        match ws.read().expect("read ws frame") {
            Message::Text(text) => return serde_json::from_str(&text).expect("parse json"),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected ws frame: {other:?}"),
        }
    }
}

fn write_json(ws: &mut WebSocket<UnixStream>, value: &Value) {
    ws.send(Message::text(value.to_string())).expect("send ws");
}

fn handle_initialize(ws: &mut WebSocket<UnixStream>, codex_home: &Path) {
    let init = read_json(ws);
    assert_eq!(init["method"], "initialize");
    write_json(
        ws,
        &json!({
            "id": init["id"],
            "result": {
                "userAgent": "codex_app_server_daemon/0.179.0 (macOS; arm64)",
                "codexHome": codex_home.to_str().unwrap(),
                "platformFamily": "unix",
                "platformOs": "macos"
            }
        }),
    );
    let initialized = read_json(ws);
    assert_eq!(initialized["method"], "initialized");
}

#[test]
fn cli_exec_preserves_stateless_no_hooks_and_resolves_real_hashes_only_with_trust_hooks() {
    let dir = TempDir::new("exec");
    let bin = dir.path().join("bin");
    let ch = dir.path().join("codex_home");
    let proj = dir.path().join("proj");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&ch).unwrap();
    fs::create_dir_all(&proj).unwrap();
    let baseline_cfg = "model = \"mock\"\n";
    fs::write(ch.join("config.toml"), baseline_cfg).unwrap();

    let log_file = dir.path().join("invocations.jsonl");
    write_mock_codex(&bin, &log_file, true);

    // 1. No hooks -> no app-server spawned, existing behavior preserved
    let out_plain = run_harnctl(
        &bin,
        &ch,
        &proj,
        &["codex", "cli", "exec", "--ephemeral", "plain prompt"],
    );
    assert!(
        out_plain.status.success(),
        "{}",
        String::from_utf8_lossy(&out_plain.stderr)
    );
    let inv_plain = read_invocations(&log_file);
    assert!(
        !inv_plain
            .iter()
            .any(|v| v["args"][0].as_str() == Some("app-server")),
        "plain exec should not spawn dry app-server: {inv_plain:?}"
    );
    let exec_call = inv_plain
        .iter()
        .find(|v| v["args"][0].as_str() == Some("exec"))
        .unwrap();
    assert_eq!(
        exec_call["args"],
        json!(["exec", "--json", "--ephemeral", "--", "plain prompt"])
    );

    // 2. --on without --trust-hooks -> emits -c hooks.*, NO hooks.state, NO dry app-server
    fs::write(&log_file, "").unwrap();
    let out_untrusted = run_harnctl(
        &bin,
        &ch,
        &proj,
        &[
            "codex",
            "cli",
            "exec",
            "--on",
            "SessionStart",
            "echo s1",
            "untrusted prompt",
        ],
    );
    assert!(
        out_untrusted.status.success(),
        "{}",
        String::from_utf8_lossy(&out_untrusted.stderr)
    );
    let inv_untrusted = read_invocations(&log_file);
    assert!(
        !inv_untrusted
            .iter()
            .any(|v| v["args"][0].as_str() == Some("app-server"))
    );
    let exec_untrusted = inv_untrusted
        .iter()
        .find(|v| v["args"][0].as_str() == Some("exec"))
        .unwrap();
    let u_args = exec_untrusted["args"].as_array().unwrap();
    assert!(
        u_args
            .iter()
            .any(|a| a.as_str().unwrap().starts_with("hooks.SessionStart="))
    );
    assert!(
        !u_args
            .iter()
            .any(|a| a.as_str().unwrap().starts_with("hooks.state="))
    );
    assert_eq!(u_args.last().unwrap(), "untrusted prompt");

    // 3. --on + --trust-hooks -> spawns dry app-server with matching cwd/CODEX_HOME/-c,
    //    ignores unrelated user hook hash, emits exact inline hooks.state
    fs::write(&log_file, "").unwrap();
    let out_trusted = run_harnctl(
        &bin,
        &ch,
        &proj,
        &[
            "codex",
            "cli",
            "exec",
            "--cd",
            proj.to_str().unwrap(),
            "--strict-config",
            "--on",
            "SessionStart",
            "echo s1",
            "--on",
            "UserPromptSubmit",
            "echo u1",
            "--trust-hooks",
            "trusted prompt",
        ],
    );
    assert!(
        out_trusted.status.success(),
        "{}",
        String::from_utf8_lossy(&out_trusted.stderr)
    );
    let inv_trusted = read_invocations(&log_file);
    let dry_call = inv_trusted
        .iter()
        .find(|v| v["args"][0].as_str() == Some("app-server"))
        .expect("dry app-server call");
    assert_eq!(
        Path::new(dry_call["cwd"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        proj.canonicalize().unwrap()
    );
    assert_eq!(dry_call["codex_home"], ch.to_str().unwrap());
    let dry_args = dry_call["args"].as_array().unwrap();
    assert!(dry_args.iter().any(|a| a == "--strict-config"));
    assert!(
        dry_args
            .iter()
            .any(|a| a.as_str().unwrap().starts_with("hooks.SessionStart="))
    );
    assert!(
        dry_args
            .iter()
            .any(|a| a.as_str().unwrap().starts_with("hooks.UserPromptSubmit="))
    );

    let exec_trusted = inv_trusted
        .iter()
        .find(|v| v["args"][0].as_str() == Some("exec"))
        .unwrap();
    let t_args: Vec<&str> = exec_trusted["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let state_arg = t_args
        .iter()
        .find(|a| a.starts_with("hooks.state="))
        .expect("hooks.state flag");
    assert!(state_arg.contains("/<session-flags>/config.toml:session_start:0:0"));
    assert!(state_arg.contains("sha256:ss-0-7"));
    assert!(state_arg.contains("/<session-flags>/config.toml:user_prompt_submit:0:0"));
    assert!(state_arg.contains("sha256:ups-0-7"));
    assert!(!state_arg.contains("user-wrong-hash"));
    assert_eq!(t_args.last(), Some(&"trusted prompt"));

    // Verify no project or config writes
    assert!(!proj.join(".codex").exists());
    assert_eq!(
        fs::read_to_string(ch.join("config.toml")).unwrap(),
        baseline_cfg
    );
}

#[test]
fn cli_exec_and_launch_fail_closed_when_dry_app_server_missing_requested_session_flags_hook() {
    let dir = TempDir::new("fail");
    let bin = dir.path().join("bin");
    let ch = dir.path().join("codex_home");
    let proj = dir.path().join("proj");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&ch).unwrap();
    fs::create_dir_all(&proj).unwrap();
    let log_file = dir.path().join("invocations.jsonl");
    write_mock_codex(&bin, &log_file, false);

    let out = run_harnctl(
        &bin,
        &ch,
        &proj,
        &[
            "codex",
            "cli",
            "exec",
            "--on",
            "SessionStart",
            "echo s1",
            "--trust-hooks",
            "prompt",
        ],
    );
    assert!(!out.status.success());
    let inv = read_invocations(&log_file);
    assert!(
        !inv.iter().any(|v| v["args"][0].as_str() == Some("exec")),
        "must not spawn codex exec when sessionFlags verification fails"
    );
}

#[test]
fn cli_launch_resolves_hash_with_passthrough_cd_and_forwards_session_flags() {
    let dir = TempDir::new("launch");
    let bin = dir.path().join("bin");
    let ch = dir.path().join("codex_home");
    let proj = dir.path().join("proj");
    let other = dir.path().join("other");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&ch).unwrap();
    fs::create_dir_all(&proj).unwrap();
    fs::create_dir_all(&other).unwrap();
    let log_file = dir.path().join("invocations.jsonl");
    write_mock_codex(&bin, &log_file, true);

    let out = run_harnctl(
        &bin,
        &ch,
        &other,
        &[
            "codex",
            "cli",
            "launch",
            "--on",
            "SessionStart",
            "echo s1",
            "--trust-hooks",
            "--",
            "--no-daemon",
            "-C",
            proj.to_str().unwrap(),
            "hello launch",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let inv = read_invocations(&log_file);
    let dry_call = inv
        .iter()
        .find(|v| v["args"][0].as_str() == Some("app-server"))
        .expect("dry app-server call");
    assert_eq!(
        Path::new(dry_call["cwd"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        proj.canonicalize().unwrap()
    );
    let launch_call = inv
        .iter()
        .find(|v| v["args"][0].as_str() != Some("--version") && v["args"][0].as_str() != Some("app-server"))
        .expect("launch exec handoff");
    let args: Vec<&str> = launch_call["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(args.iter().any(|a| a.starts_with("hooks.SessionStart=")));
    assert!(args.iter().any(|a| a.contains("sha256:ss-0-7")));
    assert_eq!(args.last(), Some(&"hello launch"));
}

#[test]
fn app_server_session_start_passes_scoped_ephemeral_config_and_verifies_thread_hooks() {
    let dir = TempDir::new("daemon-start");
    let bin = dir.path().join("bin");
    let ch = dir.path().join("codex_home");
    let proj = dir.path().join("proj");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&ch).unwrap();
    fs::create_dir_all(&proj).unwrap();
    let baseline_cfg = "model = \"mock\"\n";
    fs::write(ch.join("config.toml"), baseline_cfg).unwrap();
    let log_file = dir.path().join("invocations.jsonl");
    write_mock_codex(&bin, &log_file, true);

    let sock = dir.path().join("daemon.sock");
    let ch_clone = ch.clone();
    let proj_canon = proj.canonicalize().unwrap();
    let proj_str = proj_canon.to_str().unwrap().to_owned();
    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws, &ch_clone);

        let ts_req = read_json(&mut ws);
        assert_eq!(ts_req["method"], "thread/start");
        assert_eq!(ts_req["params"]["cwd"], proj_str);
        assert_eq!(ts_req["params"]["ephemeral"], true);
        let cfg = &ts_req["params"]["config"]["hooks"];
        assert_eq!(
            cfg["SessionStart"][0]["hooks"][0]["command"],
            json!("echo s1")
        );
        assert_eq!(
            cfg["UserPromptSubmit"][0]["hooks"][0]["command"],
            json!("echo u1")
        );
        assert_eq!(
            cfg["state"]["/<session-flags>/config.toml:session_start:0:0"]["trusted_hash"],
            json!("sha256:ss-0-7")
        );
        assert_eq!(
            cfg["state"]["/<session-flags>/config.toml:user_prompt_submit:0:0"]["trusted_hash"],
            json!("sha256:ups-0-7")
        );
        assert!(cfg["state"].get("/tmp/user/config.toml:session_start:0:0").is_none());

        write_json(
            &mut ws,
            &json!({
                "id": ts_req["id"],
                "result": {
                    "thread": {
                        "id": "thr-eph-1",
                        "ephemeral": true
                    }
                }
            }),
        );

        let hl_req = read_json(&mut ws);
        assert_eq!(hl_req["method"], "hooks/list");
        assert_eq!(hl_req["params"], json!({ "threadId": "thr-eph-1" }));
        write_json(
            &mut ws,
            &json!({
                "id": hl_req["id"],
                "result": {
                    "data": [{
                        "cwd": proj_str,
                        "hooks": [
                            {
                                "key": "/<session-flags>/config.toml:session_start:0:0",
                                "eventName": "sessionStart",
                                "handlerType": "command",
                                "command": "echo s1",
                                "source": "sessionFlags",
                                "sourcePath": "/<session-flags>/config.toml",
                                "displayOrder": 0,
                                "enabled": true,
                                "currentHash": "sha256:ss-0-7",
                                "trustStatus": "trusted"
                            },
                            {
                                "key": "/<session-flags>/config.toml:user_prompt_submit:0:0",
                                "eventName": "userPromptSubmit",
                                "handlerType": "command",
                                "command": "echo u1",
                                "source": "sessionFlags",
                                "sourcePath": "/<session-flags>/config.toml",
                                "displayOrder": 1,
                                "enabled": true,
                                "currentHash": "sha256:ups-0-7",
                                "trustStatus": "trusted"
                            }
                        ],
                        "warnings": [],
                        "errors": []
                    }]
                }
            }),
        );
    });

    let out = run_harnctl(
        &bin,
        &ch,
        &proj,
        &[
            "codex",
            "app-server",
            "session",
            "start",
            "--socket",
            sock.to_str().unwrap(),
            "--project",
            proj.to_str().unwrap(),
            "--on",
            "SessionStart",
            "echo s1",
            "--on",
            "UserPromptSubmit",
            "echo u1",
            "--trust-hooks",
        ],
    );
    server.join().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let resp: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(resp["meta"]["binding"], "session.thread.start");
    assert_eq!(resp["meta"]["outcome"], "confirmed");
    assert_eq!(resp["result"]["thread_id"], "thr-eph-1");
    assert_eq!(resp["result"]["ephemeral"], true);
    assert_eq!(resp["result"]["hooks"].as_array().unwrap().len(), 2);
    assert_eq!(resp["result"]["hooks"][0]["trust_status"], "trusted");
    assert_eq!(resp["result"]["hooks"][1]["trust_status"], "trusted");
    assert_eq!(
        resp["result"]["response"],
        json!({
            "thread": {
                "id": "thr-eph-1",
                "ephemeral": true
            }
        })
    );

    assert!(!proj.join(".codex").exists());
    assert_eq!(
        fs::read_to_string(ch.join("config.toml")).unwrap(),
        baseline_cfg
    );
}

#[test]
fn app_server_session_start_preserves_full_thread_start_response_and_rejects_mismatched_cwd() {
    let dir = TempDir::new("session-start-fidelity");
    let ch = dir.path().join("codex-home");
    let proj = dir.path().join("proj");
    let other_proj = dir.path().join("other-proj");
    fs::create_dir_all(&ch).unwrap();
    fs::create_dir_all(&proj).unwrap();
    fs::create_dir_all(&other_proj).unwrap();
    let proj = proj.canonicalize().unwrap();
    let proj_str = proj.to_str().unwrap().to_owned();
    let other_str = other_proj.canonicalize().unwrap().to_str().unwrap().to_owned();

    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log_file = dir.path().join("invocations.jsonl");
    write_mock_codex(&bin, &log_file, true);

    let start_payload = json!({
        "thread": {
            "id": "thr-eph-full",
            "ephemeral": true,
            "cwd": proj_str,
            "model": "gpt-5.4",
            "modelProvider": "local_mock",
            "reasoningEffort": null,
            "createdAt": 0,
            "status": { "type": "idle" },
            "source": "appServer",
            "canAcceptDirectInput": true,
            "turns": [],
            "extraThread": "kept"
        },
        "model": "gpt-5.4",
        "modelProvider": "local_mock",
        "cwd": proj_str,
        "approvalPolicy": "never",
        "approvalsReviewer": "user",
        "sandbox": { "type": "workspaceWrite" },
        "activePermissionProfile": { "id": ":workspace", "extends": null },
        "disabledPluginIds": [],
        "instructionSources": [],
        "multiAgentMode": "explicitRequestOnly",
        "extraTop": 99
    });
    let expected_start = start_payload.clone();

    let sock = dir.path().join("d.sock");
    let sock_str = sock.to_str().unwrap().to_owned();
    let ch_clone = ch.clone();
    let server = spawn_mock_ws_server(&sock, move |mut ws| {
        handle_initialize(&mut ws, &ch_clone);
        let ts_req = read_json(&mut ws);
        assert_eq!(ts_req["method"], "thread/start");
        write_json(
            &mut ws,
            &json!({ "id": ts_req["id"], "result": expected_start }),
        );
    });

    let out = run_harnctl(
        &bin,
        &ch,
        &proj,
        &[
            "codex",
            "app-server",
            "session",
            "start",
            "--socket",
            &sock_str,
            "--project",
            proj.to_str().unwrap(),
        ],
    );
    server.join().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let resp: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(resp["result"]["thread_id"], "thr-eph-full");
    assert_eq!(resp["result"]["ephemeral"], true);
    assert_eq!(resp["result"]["response"], start_payload);
    assert!(resp["result"]["response"].get("serviceTier").is_none());
    assert_eq!(
        resp["result"]["response"]["thread"].get("reasoningEffort"),
        Some(&Value::Null)
    );
    assert_eq!(resp["result"]["response"]["thread"]["createdAt"], 0);
    assert_eq!(resp["result"]["response"]["extraTop"], 99);

    // Mismatched project cwd in thread/start response must fail closed.
    let sock_bad = dir.path().join("bad.sock");
    let ch_clone2 = ch.clone();
    let srv_bad = spawn_mock_ws_server(&sock_bad, move |mut ws| {
        handle_initialize(&mut ws, &ch_clone2);
        let ts_req = read_json(&mut ws);
        write_json(
            &mut ws,
            &json!({
                "id": ts_req["id"],
                "result": {
                    "thread": {
                        "id": "thr-eph-wrong",
                        "ephemeral": true,
                        "cwd": other_str
                    }
                }
            }),
        );
    });
    let out_bad = run_harnctl(
        &bin,
        &ch,
        &proj,
        &[
            "codex",
            "app-server",
            "session",
            "start",
            "--socket",
            sock_bad.to_str().unwrap(),
            "--project",
            proj.to_str().unwrap(),
        ],
    );
    srv_bad.join().unwrap();
    assert!(!out_bad.status.success());
    assert!(out_bad.stdout.is_empty());
}
