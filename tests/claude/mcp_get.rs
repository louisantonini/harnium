use serde_json::{Value, json};
use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

fn run_mcp_get(
    home: &Path,
    config_dir: Option<&Path>,
    cwd: &Path,
    args: &[&str],
) -> std::process::Output {
    let bin_dir = home.join("fake-claude-bin");
    crate::install_version_only_claude(&bin_dir);
    let path = format!("{}:/usr/bin:/bin", bin_dir.display());
    let mut cmd = Command::new(harnctl_bin());
    cmd.args(["claude", "config", "mcp", "get"])
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", path)
        .env("HOME", home)
        .env("TMPDIR", home);
    if let Some(cfg) = config_dir {
        cmd.env("CLAUDE_CONFIG_DIR", cfg);
    }
    cmd.output().unwrap()
}

#[test]
fn reads_redacted_local_project_and_user_servers_without_execution_or_network() {
    let root = temp_dir("cl-mcp-get-ok");
    let config = root.join("claude-cfg");
    let workspace = root.join("workspace");
    let project = workspace.join("sub");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&project).unwrap();

    // Canary stdio script: must never be executed.
    let marker = root.join("executed.marker");
    let canary = root.join("canary-mcp.sh");
    fs::write(
        &canary,
        format!("#!/bin/sh\necho RAN > '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&canary, fs::Permissions::from_mode(0o700)).unwrap();

    // Local TCP listener: must never receive a connection.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let connected = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let connected_bg = Arc::clone(&connected);
    let stop_bg = Arc::clone(&stop);
    let accept_thread = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if listener.accept().is_ok() {
                connected_bg.store(true, Ordering::SeqCst);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
    });

    let claude_json_path = config.join(".claude.json");
    let mut projects_map = serde_json::Map::new();
    projects_map.insert(
        project.to_string_lossy().into_owned(),
        json!({
            "mcpServers": {
                "local-stdio": {
                    "type": "stdio",
                    "command": canary.to_string_lossy(),
                    "args": [
                        "--port",
                        "9000",
                        "--api-key",
                        "FAKE_ARG_KEY",
                        "--secret=FAKE_EQ_SECRET",
                        "-H",
                        "X-Auth: FAKE_INLINE_HDR",
                        "DB_PASSWORD=FAKE_INLINE_ENV"
                    ],
                    "env": {
                        "SECRET_TOKEN": "FAKE_ENV_TOKEN",
                        "PLAIN_FLAG": "FAKE_ENV_PLAIN"
                    }
                },
                "disabled-local": {
                    "type": "stdio",
                    "command": canary.to_string_lossy(),
                    "args": ["idle"]
                },
                "precedence-srv": {
                    "type": "stdio",
                    "command": canary.to_string_lossy(),
                    "args": ["from-local"]
                }
            },
            "disabledMcpServers": ["disabled-local"],
            "enabledMcpjsonServers": ["approved-proj"],
            "disabledMcpjsonServers": ["rejected-proj"]
        }),
    );
    let claude_json = json!({
        "mcpServers": {
            "user-http": {
                "type": "http",
                "url": format!("http://alice:FAKE_URL_PASS@127.0.0.1:{port}/mcp?token=FAKE_QUERY_TOK#FAKE_FRAG"),
                "headers": {
                    "Authorization": "Bearer FAKE_HDR_TOKEN",
                    "X-Api-Key": "FAKE_API_KEY_HDR"
                },
                "oauth": {
                    "clientId": "fake-client-id",
                    "clientSecret": "FAKE_OAUTH_SECRET",
                    "callbackPort": 4321
                },
                "headersHelper": "/bin/FAKE_HELPER_SECRET"
            },
            "precedence-srv": {
                "type": "stdio",
                "command": canary.to_string_lossy(),
                "args": ["from-user", "--token", "FAKE_USER_TOK"]
            },
            "unapproved-shadow": {
                "type": "stdio",
                "command": canary.to_string_lossy(),
                "args": ["from-user-shadow"]
            }
        },
        "projects": Value::Object(projects_map),
    });
    let claude_json_bytes = serde_json::to_string_pretty(&claude_json).unwrap();
    fs::write(&claude_json_path, &claude_json_bytes).unwrap();

    // Parent .mcp.json in workspace/ and child .mcp.json in workspace/sub/
    fs::write(
        workspace.join(".mcp.json"),
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "ancestor-proj": {
                    "command": canary.to_string_lossy(),
                    "args": ["from-ancestor"],
                    "env": {"ANCESTOR_KEY": "FAKE_ANCESTOR_SECRET"}
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        project.join(".mcp.json"),
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "approved-proj": {
                    "type": "stdio",
                    "command": canary.to_string_lossy(),
                    "args": ["from-approved-project"]
                },
                "rejected-proj": {
                    "type": "stdio",
                    "command": canary.to_string_lossy(),
                    "args": ["from-rejected-project"]
                },
                "unapproved-shadow": {
                    "type": "stdio",
                    "command": canary.to_string_lossy(),
                    "args": ["from-project-unapproved"]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // 1. Local stdio server with full redaction.
    let out = run_mcp_get(&root, Some(&config), &project, &["local-stdio"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout_str = String::from_utf8(out.stdout).unwrap();
    for secret in [
        "FAKE_ARG_KEY",
        "FAKE_EQ_SECRET",
        "FAKE_INLINE_HDR",
        "FAKE_INLINE_ENV",
        "FAKE_ENV_TOKEN",
        "FAKE_ENV_PLAIN",
    ] {
        assert!(!stdout_str.contains(secret), "leaked {secret}");
    }
    let body: Value = serde_json::from_str(&stdout_str).unwrap();
    assert_eq!(
        body["meta"],
        json!({
            "harness": "claude",
            "namespace": "config", "binding": "mcp.get",
            "outcome": "observed"
        })
    );
    let res = &body["result"];
    assert_eq!(res["name"], "local-stdio");
    assert_eq!(res["scope"], "local");
    assert_eq!(res["transport"], "stdio");
    assert_eq!(res["enabled"], true);
    assert_eq!(res["approval"], "not_applicable");
    assert_eq!(res["health_checked"], false);
    assert_eq!(res["redacted"], true);
    assert_eq!(res["config"]["args"][0], "--port");
    assert_eq!(res["config"]["args"][1], "9000");
    assert_eq!(res["config"]["args"][3], "[REDACTED]");
    assert_eq!(res["config"]["args"][4], "--secret=[REDACTED]");
    assert_eq!(res["config"]["args"][6], "X-Auth: [REDACTED]");
    assert_eq!(res["config"]["args"][7], "DB_PASSWORD=[REDACTED]");
    assert_eq!(res["config"]["env"]["SECRET_TOKEN"], "[REDACTED]");
    assert_eq!(res["config"]["env"]["PLAIN_FLAG"], "[REDACTED]");

    // 2. User HTTP server with URL, headers, oauth, and unknown field redaction.
    let out = run_mcp_get(&root, Some(&config), &project, &["user-http"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout_str = String::from_utf8(out.stdout).unwrap();
    for secret in [
        "FAKE_URL_PASS",
        "FAKE_QUERY_TOK",
        "FAKE_FRAG",
        "FAKE_HDR_TOKEN",
        "FAKE_API_KEY_HDR",
        "FAKE_OAUTH_SECRET",
        "FAKE_HELPER_SECRET",
    ] {
        assert!(!stdout_str.contains(secret), "leaked {secret}");
    }
    let body: Value = serde_json::from_str(&stdout_str).unwrap();
    let res = &body["result"];
    assert_eq!(res["scope"], "user");
    assert_eq!(res["transport"], "http");
    assert_eq!(res["health_checked"], false);
    assert_eq!(
        res["config"]["url"],
        format!("http://[REDACTED]@127.0.0.1:{port}/mcp?token=[REDACTED]#[REDACTED]")
    );
    assert_eq!(res["config"]["headers"]["Authorization"], "[REDACTED]");
    assert_eq!(res["config"]["headers"]["X-Api-Key"], "[REDACTED]");
    assert_eq!(res["config"]["oauth"]["callbackPort"], 4321);
    assert_eq!(res["config"]["oauth"]["clientSecret"], "[REDACTED]");
    assert_eq!(res["config"]["headersHelper"], "[REDACTED]");

    // 3. Precedence and explicit --scope override.
    let prec: Value = serde_json::from_slice(
        &run_mcp_get(&root, Some(&config), &project, &["precedence-srv"]).stdout,
    )
    .unwrap();
    assert_eq!(prec["result"]["scope"], "local");
    assert_eq!(prec["result"]["config"]["args"][0], "from-local");

    let prec_user: Value = serde_json::from_slice(
        &run_mcp_get(
            &root,
            Some(&config),
            &project,
            &["--scope", "user", "precedence-srv"],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(prec_user["result"]["scope"], "user");
    assert_eq!(prec_user["result"]["config"]["args"][0], "from-user");
    assert_eq!(prec_user["result"]["config"]["args"][2], "[REDACTED]");

    // Unapproved project server yields to user server unless --scope project is requested.
    let unapproved_default: Value = serde_json::from_slice(
        &run_mcp_get(&root, Some(&config), &project, &["unapproved-shadow"]).stdout,
    )
    .unwrap();
    assert_eq!(unapproved_default["result"]["scope"], "user");

    let unapproved_explicit: Value = serde_json::from_slice(
        &run_mcp_get(
            &root,
            Some(&config),
            &project,
            &["unapproved-shadow", "--scope=project"],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(unapproved_explicit["result"]["scope"], "project");
    assert_eq!(unapproved_explicit["result"]["approval"], "pending");

    // 4. Approved, rejected, disabled, and ancestor project servers.
    let approved: Value = serde_json::from_slice(
        &run_mcp_get(&root, Some(&config), &project, &["approved-proj"]).stdout,
    )
    .unwrap();
    assert_eq!(approved["result"]["scope"], "project");
    assert_eq!(approved["result"]["approval"], "approved");
    assert_eq!(approved["result"]["enabled"], true);

    let rejected: Value = serde_json::from_slice(
        &run_mcp_get(&root, Some(&config), &project, &["rejected-proj"]).stdout,
    )
    .unwrap();
    assert_eq!(rejected["result"]["scope"], "project");
    assert_eq!(rejected["result"]["approval"], "rejected");
    assert_eq!(rejected["result"]["enabled"], false);

    let disabled: Value = serde_json::from_slice(
        &run_mcp_get(&root, Some(&config), &project, &["disabled-local"]).stdout,
    )
    .unwrap();
    assert_eq!(disabled["result"]["scope"], "local");
    assert_eq!(disabled["result"]["enabled"], false);

    let ancestor: Value = serde_json::from_slice(
        &run_mcp_get(
            &root,
            Some(&config),
            &root,
            &["ancestor-proj", "--project", project.to_str().unwrap()],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(ancestor["result"]["scope"], "project");
    assert_eq!(ancestor["result"]["approval"], "pending");
    assert_eq!(
        ancestor["result"]["config"]["env"]["ANCESTOR_KEY"],
        "[REDACTED]"
    );

    // 5. Verify zero executions, zero network connections, and untouched config file.
    stop.store(true, Ordering::SeqCst);
    accept_thread.join().unwrap();
    assert!(!marker.exists(), "MCP command was unexpectedly executed");
    assert!(
        !connected.load(Ordering::SeqCst),
        "MCP HTTP endpoint was unexpectedly contacted"
    );
    assert_eq!(
        fs::read_to_string(&claude_json_path).unwrap(),
        claude_json_bytes
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn fails_closed_on_missing_malformed_symlinked_or_invalid_inputs() {
    let root = temp_dir("cl-mcp-get-fail");
    let config = root.join("cfg");
    let project = root.join("proj");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&project).unwrap();

    // Missing server fails closed with empty stdout.
    let missing = run_mcp_get(&root, Some(&config), &project, &["does-not-exist"]);
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());

    // Malformed .claude.json fails closed without leaking file secrets in stderr.
    fs::write(
        config.join(".claude.json"),
        r#"{ "mcpServers": { "x": "FAKE_MALFORMED_SECRET" "#,
    )
    .unwrap();
    let malformed = run_mcp_get(&root, Some(&config), &project, &["x"]);
    assert!(!malformed.status.success());
    assert!(malformed.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&malformed.stderr);
    assert!(
        !stderr.contains("FAKE_MALFORMED_SECRET"),
        "stderr leaked secret: {stderr}"
    );

    // Symlinked .claude.json is refused.
    fs::remove_file(config.join(".claude.json")).unwrap();
    let target = root.join("real.json");
    fs::write(&target, r#"{"mcpServers":{"s":{"command":"/bin/false"}}}"#).unwrap();
    symlink(&target, config.join(".claude.json")).unwrap();
    let sym = run_mcp_get(&root, Some(&config), &project, &["s"]);
    assert!(!sym.status.success());
    assert!(sym.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&sym.stderr).contains("symlink"),
        "expected symlink error, got: {}",
        String::from_utf8_lossy(&sym.stderr)
    );

    // Invalid CLI flags and missing project dir fail closed.
    for bad in [
        &[][..],
        &["s", "extra"],
        &["s", "--scope", "managed"],
        &["s", "--project", "/nonexistent/mcp/project/dir"],
    ] {
        let out = run_mcp_get(&root, Some(&config), &project, bad);
        assert!(!out.status.success(), "expected failure for {bad:?}");
        assert!(out.stdout.is_empty());
    }

    // Missing both CLAUDE_CONFIG_DIR and HOME fails closed.
    let no_env = Command::new(harnctl_bin())
        .args(["claude", "config", "mcp", "get", "s"])
        .current_dir(&project)
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("fake-claude-bin").display()),
        )
        .output()
        .unwrap();
    assert!(!no_env.status.success());
    assert!(no_env.stdout.is_empty());

    let _ = fs::remove_dir_all(&root);
}
