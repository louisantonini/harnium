use harnium::harnesses::{HARNESSES, permissions::*, terminal::observation};
use serde_json::{Value, json};
use std::{
    io::Write,
    os::unix::net::UnixListener,
    path::Path,
    process::{Command, Stdio},
};

fn launch(
    kind: &str,
    args: &[String],
    controls: LaunchControls,
) -> harnium::core::Result<Vec<String>> {
    let h = HARNESSES.iter().find(|h| h.name == kind).unwrap();
    Ok(
        h.launch_with_controls(Path::new("/harnctl"), Path::new("/project"), args, controls)?
            .arguments,
    )
}

#[test]
fn fresh_and_resumed_launches_use_native_controls() {
    for base in [
        vec![],
        vec!["--resume", "11111111-1111-4111-8111-111111111111"],
    ] {
        let check = |kind: &str, controls, expected: &[&str]| {
            let args = base.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            assert_eq!(
                launch(kind, &args, controls).unwrap(),
                [&[kind, "cli", "launch"][..], &base, expected].concat()
            );
        };
        use LaunchControls::*;
        check(
            "claude",
            Claude {
                mode: None,
                disable_auto_update: false,
            },
            &[],
        );
        check(
            "antigravity",
            Antigravity {
                mode: None,
                sandbox: false,
            },
            &[],
        );
        check(
            "codex",
            Codex {
                sandbox: None,
                approval: None,
                workspace_write_network: None,
                disable_update_check: false,
            },
            &[],
        );
        for m in ClaudeMode::VALUES {
            check(
                "claude",
                Claude {
                    mode: Some(m.parse().unwrap()),
                    disable_auto_update: true,
                },
                &["--no-auto-update", "--permission-mode", m],
            );
        }
        for m in AgyMode::VALUES {
            check(
                "antigravity",
                Antigravity {
                    mode: Some(m.parse().unwrap()),
                    sandbox: true,
                },
                &["--mode", m, "--sandbox"],
            );
        }
        for s in CodexSandbox::VALUES {
            for a in CodexApproval::VALUES {
                check(
                    "codex",
                    Codex {
                        sandbox: Some(s.parse().unwrap()),
                        approval: Some(a.parse().unwrap()),
                        workspace_write_network: None,
                        disable_update_check: false,
                    },
                    &["--sandbox", s, "--approval-policy", a],
                );
            }
        }
        for allow in [true, false] {
            check(
                "codex",
                Codex {
                    sandbox: Some(CodexSandbox::WorkspaceWrite),
                    approval: None,
                    workspace_write_network: Some(allow),
                    disable_update_check: true,
                },
                &[
                    "--sandbox",
                    "workspace-write",
                    "--",
                    "-c",
                    "check_for_update_on_startup=false",
                    "-c",
                    &format!("sandbox_workspace_write.network_access={allow}"),
                ],
            );
        }
    }
}

#[test]
fn rejected_controls_never_produce_a_command() {
    let claude = LaunchControls::Claude {
        mode: Some(ClaudeMode::Plan),
        disable_auto_update: false,
    };
    assert!(launch("codex", &[], claude).is_err());
    assert!(
        launch(
            "claude",
            &["--".into(), "--dangerously-skip-permissions".into()],
            claude
        )
        .is_err()
    );
    assert!("bypassPermissions".parse::<ClaudeMode>().is_err());
    assert!("untrusted".parse::<CodexApproval>().is_err());
    for sandbox in [None, Some(CodexSandbox::ReadOnly), Some(CodexSandbox::Full)] {
        assert!(
            launch(
                "codex",
                &[],
                LaunchControls::Codex {
                    sandbox,
                    approval: None,
                    workspace_write_network: Some(true),
                    disable_update_check: false
                }
            )
            .is_err()
        );
    }
}

#[test]
fn native_observations_preserve_unknowns_and_distinguish_absence() {
    let v = json!({"permission_mode":"bypassPermissions","cycle_mode":"future","sandbox":{"enabled":false}});
    assert_eq!(
        CallbackPermissions::decode("claude", &v)
            .unwrap()
            .known_mode(),
        Some("bypassPermissions")
    );
    let agy = CallbackPermissions::decode("antigravity", &v).unwrap();
    assert_eq!(agy.known_mode(), None);
    assert_eq!(
        agy,
        CallbackPermissions::Antigravity {
            mode: Some("future"),
            sandbox: Some(false)
        }
    );
    assert!(CallbackPermissions::decode("claude", &json!({"model":{}})).is_none());
    let report=CodexTurnPolicy::decode(&json!({"type":"turn_context","payload":{"approval_policy":"future","sandbox_policy":{"type":"external-sandbox"}}})).unwrap();
    assert_eq!(report.approval.as_deref(), Some("future"));
    assert_eq!(report.known_approval(), None);
    assert_eq!(report.known_sandbox(), Some("external-sandbox"));
    assert_eq!(report.network_access, None);
}

#[test]
fn cli_forwards_only_the_library_projection() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("report");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let input = json!({"session_id":"abc","permission_mode":"manual","cycle_mode":"auto","sandbox":{"enabled":false,"paths":["secret"]},"prompt":"secret","credentials":"secret"});
    for kind in ["claude-mode", "antigravity", "codex"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_harnctl"))
            .args(["__terminal-callback", kind])
            .arg(&socket)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success());
        let report: Value = serde_json::from_reader(listener.accept().unwrap().0).unwrap();
        assert!(!report.to_string().contains("secret"));
        assert_eq!(report, observation(kind, &input));
    }
}
