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
                    let decl = req["params"]["functionDeclaration"].as_str().unwrap_or("");
                    if decl.contains("this.host.onInput") {
                        json!({"id": id, "result": {"result": {"objectId": "on-input-1"}}})
                    } else {
                        declarations.push(decl.to_owned());
                        let value = handler(decl);
                        json!({"id": id, "result": {"result": {"value": value}}})
                    }
                }
                _ => json!({"id": id, "error": {"message": "unexpected method"}}),
            };
            let _ = ws.send(Message::text(reply.to_string()));
        }
        declarations
    })
}

#[test]
fn bindings_exposes_account_usage_contract() {
    let dir = temp_dir("harnctl-cl-quota-caps");
    write_fake_claude(&dir, "2.1.332");

    let out = run_harnctl(&dir, &["bindings"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let result = &body["result"];
    assert_eq!(result["commands"]["runtime inspect account.usage"], "account.usage");

    let entry = &result["interfaces"]["runtime"]["account.usage"];
    assert_eq!(entry["implemented"], true);
    assert!(entry["available"].is_null());
    assert_eq!(entry["contract"]["effect"], "read");
    assert_eq!(entry["contract"]["command"], "runtime inspect account.usage");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inspect_account_usage_observes_valid_payload_over_mock_inspector() {
    let dir = temp_dir("harnctl-cl-quota-ok");
    write_fake_claude(&dir, "2.1.332");
    let sock = dir.join("q.sock");

    let server = spawn_mock_inspector(&sock, "2.1.332", 4242, |_| {
        json!({
            "allowance_status": "observed",
            "details_observed": true,
            "status": "allowed_warning",
            "status_known": true,
            "rate_limit_type": "five_hour",
            "rate_limit_type_known": true,
            "utilization": 0.825,
            "resets_at": 1900000000,
            "is_using_overage": false,
            "fallback_available": false,
            "overage_status": "allowed",
            "overage_status_known": true,
            "overage_resets_at": 1901000000,
            "overage_disabled_reason": null,
            "overage_scope": null,
            "daily_cap_paused": false,
            "grace_active": false,
            "extra": {"hint": "ok"},
            "omitted_fields": [],
            "turn_active": false,
        })
    });

    let out = run_harnctl(
        &dir,
        &["runtime", "inspect", "account.usage", "--socket", sock.to_str().unwrap()],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["meta"]["harness"], "claude");
    assert_eq!(body["meta"]["binding"], "account.usage");
    assert_eq!(body["meta"]["implementation"], "inspector");
    assert_eq!(body["meta"]["outcome"], "observed");
    assert_eq!(body["result"]["allowance_status"], "observed");
    assert_eq!(body["result"]["details_observed"], true);
    assert_eq!(body["result"]["status"], "allowed_warning");
    assert_eq!(body["result"]["status_known"], true);
    assert_eq!(body["result"]["rate_limit_type"], "five_hour");
    assert_eq!(body["result"]["utilization"], 0.825);
    assert_eq!(body["result"]["overage_status"], "allowed");
    assert_eq!(body["result"]["extra"]["hint"], "ok");

    let decls = server.join().unwrap();
    assert_eq!(decls.len(), 1);
    assert!(decls[0].contains("function readAccountUsage()"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inspect_account_usage_fails_closed_on_errors_and_bad_revision() {
    let dir = temp_dir("harnctl-cl-quota-fail");
    write_fake_claude(&dir, "2.1.332");

    // Missing socket
    let missing = dir.join("missing.sock");
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "account.usage",
            "--socket",
            missing.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());

    // Guarded JS error payload
    let err_sock = dir.join("err.sock");
    let server = spawn_mock_inspector(&err_sock, "2.1.332", 4243, |_| {
        json!({"error": "ambiguous or missing interactive account usage state"})
    });
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "account.usage",
            "--socket",
            err_sock.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("ambiguous or missing interactive account usage state"),
        "stderr: {stderr}"
    );
    let _ = server.join();

    // Inconsistent default payload rejected by Rust validator
    let bad_sock = dir.join("bad.sock");
    let server2 = spawn_mock_inspector(&bad_sock, "2.1.332", 4244, |_| {
        json!({
            "allowance_status": "default",
            "details_observed": false,
            "status": "rejected",
            "status_known": true,
            "rate_limit_type": null,
            "rate_limit_type_known": null,
            "utilization": null,
            "resets_at": null,
            "is_using_overage": false,
            "fallback_available": false,
            "overage_status": null,
            "overage_status_known": null,
            "overage_resets_at": null,
            "overage_disabled_reason": null,
            "overage_scope": null,
            "daily_cap_paused": false,
            "grace_active": false,
            "extra": {},
            "omitted_fields": [],
            "turn_active": false,
        })
    });
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "account.usage",
            "--socket",
            bad_sock.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    let _ = server2.join();

    // Wrong launch revision rejected by inspector handshake
    let rev_sock = dir.join("rev.sock");
    let server3 = spawn_mock_inspector(&rev_sock, "2.1.999", 4245, |_| json!({}));
    let out = run_harnctl(
        &dir,
        &[
            "runtime",
            "inspect",
            "account.usage",
            "--socket",
            rev_sock.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    let _ = server3.join();

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn js_inspectors_preserve_usage_precision_zeroes_and_approval_options() {
    let dir = temp_dir("harnctl-cl-js-fidelity");
    let usage_js = include_str!("../../src/harnesses/claude/bindings/conversation/account_usage.js");
    let approval_js = include_str!("../../src/harnesses/claude/bindings/approval/approval.js");
    let harness = r#"
const assert = require("assert");
const fs = require("fs");
const readUsage = new Function(`return (${fs.readFileSync(process.argv[1], "utf8")}).call(this);`);
const runApproval = new Function("input", `return (${fs.readFileSync(process.argv[2], "utf8")}).call(this, input);`);

function makeUsageRenderer(limitsState) {
    const turnNode = {
        memoizedProps: {
            session: {},
            messageQueue: {},
            store: { getState: () => ({}) },
            turn: { getSnapshot: () => ({ isQueryActive: false, isLoading: false }) },
            promptMounted: true,
        },
        memoizedState: {
            queue: { dispatch: () => {} },
            memoizedState: limitsState,
            next: null,
        },
        child: null,
        sibling: null,
    };
    return { container: { current: turnNode } };
}

// 1. Default allowed state keeps status="allowed" and details_observed=false
{
    const out = readUsage.call(makeUsageRenderer({
        status: "allowed",
        isUsingOverage: false,
        unifiedRateLimitFallbackAvailable: false,
    }));
    assert.strictEqual(out.allowance_status, "default");
    assert.strictEqual(out.details_observed, false);
    assert.strictEqual(out.status, "allowed");
    assert.strictEqual(out.status_known, true);
}

// 2. Zero utilization & reset=0 & unknown status/rateLimitType & extra keys preserved
{
    const out = readUsage.call(makeUsageRenderer({
        status: "allowed",
        rateLimitType: "custom_window",
        utilization: 0,
        resetsAt: 0,
        isUsingOverage: false,
        unifiedRateLimitFallbackAvailable: false,
        overageStatus: "future_overage",
        serverFlag: "kept",
    }));
    assert.strictEqual(out.allowance_status, "observed");
    assert.strictEqual(out.details_observed, true);
    assert.strictEqual(out.utilization, 0);
    assert.strictEqual(out.resets_at, 0);
    assert.strictEqual(out.rate_limit_type, "custom_window");
    assert.strictEqual(out.rate_limit_type_known, false);
    assert.strictEqual(out.overage_status_known, false);
    assert.deepStrictEqual(out.extra, { serverFlag: "kept" });
}

// 3. Fractional utilization preserved without rounding
{
    const out = readUsage.call(makeUsageRenderer({
        status: "allowed_warning",
        rateLimitType: "five_hour",
        utilization: 0.425,
        resetsAt: 1900000000,
        isUsingOverage: false,
        unifiedRateLimitFallbackAvailable: false,
    }));
    assert.strictEqual(out.utilization, 0.425);
}

// 4. Approval inspect preserves non-single-shot options and permissionResult without allowing resolve
{
    let onChangeCalled = 0;
    const selectNode = {
        memoizedProps: {
            declineValue: "no",
            onChange: () => { onChangeCalled++; return true; },
            options: [
                { value: "yes", label: "Yes" },
                { value: "yes-apply-suggestions", label: { $$typeof: Symbol("react") } },
                { value: "no", label: "No" },
            ],
        },
        child: null,
        sibling: null,
    };
    const dialogNode = {
        memoizedProps: {
            turn: { getSnapshot: () => ({ isQueryActive: true, isLoading: false }) },
            promptMounted: true,
            answer: () => {},
            wouldTakeAnswer: () => true,
            payload: {
                requestId: "tu_bash",
                toolName: "Bash",
                input: { command: "touch /tmp/x" },
                description: "Run shell command",
                permissionResult: {
                    behavior: "ask",
                    message: "Needs approval",
                    blockedPath: "/tmp/x",
                    decisionReason: "outside workspace",
                    suggestions: [{ type: "setMode", mode: "acceptEdits", destination: "session" }],
                },
                command: "touch /tmp/x",
            },
        },
        child: selectNode,
        sibling: null,
    };
    const renderer = { container: { current: dialogNode } };
    const insp = runApproval.call(renderer, { kind: "inspect" });
    assert.deepStrictEqual(insp.pending.decisions, []);
    assert.strictEqual(insp.pending.options.length, 3);
    assert.strictEqual(insp.pending.options[1].label, null);
    assert.strictEqual(insp.pending.options[1].label_omitted, true);
    assert.strictEqual(insp.pending.permission_result.blockedPath, "/tmp/x");
    assert.strictEqual(insp.pending.permission_result.decisionReason, "outside workspace");
    assert.strictEqual(insp.pending.payload_extra.command, "touch /tmp/x");

    const res = runApproval.call(renderer, { kind: "resolve", id: "tu_bash", decision: "allow" });
    assert.strictEqual(res.error, "no supported single-shot permission options");
    assert.strictEqual(onChangeCalled, 0);
}
"#;
    let u_path = dir.join("usage.js");
    let a_path = dir.join("approval.js");
    fs::write(&u_path, usage_js).unwrap();
    fs::write(&a_path, approval_js).unwrap();
    let out = Command::new("node")
        .arg("-e")
        .arg(harness)
        .arg(&u_path)
        .arg(&a_path)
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
