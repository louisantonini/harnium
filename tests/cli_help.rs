//! Offline CLI integration tests for hierarchical help, `--version`/`-V`,
//! prefix commands, passthrough, and near-neighbor diagnostics.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_harnctl");
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn run_isolated(args: &[&str]) -> Output {
    Command::new(BIN)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(args)
        .output()
        .expect("spawn harnctl")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn assert_readable_widths(text: &str, max_width: usize) {
    for line in text.lines() {
        let limit = if line.starts_with("Usage:") {
            130
        } else {
            max_width
        };
        assert!(
            line.chars().count() <= limit,
            "line exceeded {limit} chars ({} chars): {line}",
            line.chars().count()
        );
    }
}

fn command_section(text: &str) -> &str {
    let start = text.find("Commands:\n").map_or(0, |i| i + "Commands:\n".len());
    let rest = &text[start..];
    let end = rest.find("\nOptions:").unwrap_or(rest.len());
    &rest[..end]
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("harnctl-{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn root_help_and_version_work_without_side_effects() {
    for args in [&[][..], &["--help"][..], &["-h"][..]] {
        let out = run_isolated(args);
        assert!(out.status.success(), "{args:?} stderr: {}", stderr(&out));
        assert!(out.stderr.is_empty(), "{args:?} stderr: {}", stderr(&out));
        let text = stdout(&out);
        assert!(text.contains("Usage: harnctl <HARNESS>"));
        for root_entry in ["claude", "codex", "antigravity", "completions"] {
            assert!(text.contains(root_entry), "missing {root_entry}:\n{text}");
        }
        assert!(
            !text.contains("cli launch") && !text.contains("app-server turn"),
            "root help must not dump leaf commands:\n{text}"
        );
        assert_readable_widths(&text, 100);
    }

    for args in [&["--version"][..], &["-V"][..]] {
        let out = run_isolated(args);
        assert!(out.status.success(), "{args:?} stderr: {}", stderr(&out));
        assert!(out.stderr.is_empty(), "{args:?} stderr: {}", stderr(&out));
        assert_eq!(
            stdout(&out).trim(),
            format!("harnctl {}", env!("CARGO_PKG_VERSION"))
        );
    }

    for args in [&["completions", "--help"][..], &["completions", "-h"][..]] {
        let out = run_isolated(args);
        assert!(out.status.success(), "{args:?} stderr: {}", stderr(&out));
        let text = stdout(&out);
        assert!(text.contains("Usage: harnctl completions <SHELL>"));
        assert!(text.contains("bash") && text.contains("zsh") && text.contains("fish"));
    }
}

#[test]
fn harness_and_intermediate_help_show_immediate_children_only_with_no_trace_side_effects() {
    let dir = TempDir::new("help-trace");
    let missing_trace = dir.0.join("missing-dir").join("trace.jsonl");
    let trace_arg = format!("--trace={}", missing_trace.display());

    for (harness, expected, excluded, footer_hint) in [
        (
            "claude",
            &[
                "bindings",
                "Report version, bindings and session availability as JSON",
                "cli",
                "Launch sessions, run prompts, manage plugins and settings",
                "stream-json",
                "Emit stream-json control requests and read quota usage",
                "runtime",
                "Inspect and steer live sessions, approvals and turns",
                "registry",
                "Discover registered sessions and advertised peer features",
                "process",
                "Terminate idle interactive Claude processes",
                "config",
                "Read redacted local MCP server configuration",
                "sdk",
                "Run SDK queries and read persisted session transcripts",
                "transcript",
                "Read persisted message lineage, transcripts and turn settings",
            ][..],
            &["cli launch", "runtime turn cancel", "sdk query", "commands,", "groups:", "..."][..],
            "--inspect-socket grants full debugger access",
        ),
        (
            "codex",
            &[
                "bindings",
                "Report version, implemented bindings and session availability as JSON",
                "cli",
                "Launch interactive sessions or run non-interactive requests",
                "app-server",
                "Manage threads, turns, skills, models and approvals",
                "process",
                "Find Codex processes and thread writers",
                "rollout",
                "Read persisted rollout events and thread identities",
            ][..],
            &["cli launch", "app-server turn", "process instance list", "commands,", "groups:", "..."][..],
            "Live control requires an explicit App Server socket",
        ),
        (
            "antigravity",
            &[
                "bindings",
                "Report installed revision, commands and availability",
                "cli",
                "Launch AGY, run prompts, list models and plugins",
                "extensions",
                "Discover workspace skills known to Antigravity",
                "hooks",
                "Filter AGY hook payloads into subagent events",
                "hook-config",
                "Create workspace hook configuration files",
                "conversation",
                "Read scoped parent and subagent transcripts and mailboxes",
                "process",
                "List and terminate local Antigravity processes",
                "acp",
                "Run ACP sessions, turns, steering and approvals",
            ][..],
            &["cli launch", "acp turn start", "process instance list", "commands,", "groups:", "..."][..],
            "ACP commands start a disposable stdio server",
        ),
    ] {
        for flag in [&["--help"][..], &["-h"][..], &[][..]] {
            let mut argv = vec![harness, trace_arg.as_str()];
            argv.extend_from_slice(flag);
            let out = run_isolated(&argv);
            assert!(out.status.success(), "{argv:?} stderr: {}", stderr(&out));
            assert!(out.stderr.is_empty(), "{argv:?} stderr: {}", stderr(&out));
            assert!(
                !missing_trace.exists(),
                "help must not create trace file for {argv:?}"
            );
            let text = stdout(&out);
            assert!(text.contains(&format!("Usage: harnctl {harness}")));
            assert!(
                text.contains(footer_hint),
                "{argv:?} missing footer guidance {footer_hint:?}:\n{text}"
            );
            let commands_block = command_section(&text);
            for item in expected {
                assert!(
                    commands_block.contains(item),
                    "{argv:?} missing {item}:\n{text}"
                );
            }
            for item in excluded {
                assert!(
                    !commands_block.contains(item),
                    "{argv:?} leaked or truncated {item}:\n{text}"
                );
            }
            assert_readable_widths(&text, 100);
        }
    }

    let app_server = run_isolated(&["codex", "app-server", "--help"]);
    assert!(app_server.status.success());
    let text = stdout(&app_server);
    assert!(text.contains("Usage: harnctl codex app-server <COMMAND>"));
    assert!(text.contains("turn") && text.contains("session") && text.contains("hooks"));
    assert!(text.contains("user-prompt-submit") && text.contains("turns"));
    assert!(!text.contains("events stream") && !text.contains("session list"));
    assert!(!text.contains("..."), "unexpected truncation:\n{text}");
    assert_readable_widths(&text, 100);

    let rollout = run_isolated(&["codex", "rollout", "--help"]);
    assert!(rollout.status.success());
    let rollout_text = stdout(&rollout);
    assert!(rollout_text.contains("(2 commands: events, identity)"), "{rollout_text}");
    assert_readable_widths(&rollout_text, 100);

    let hooks = run_isolated(&["codex", "app-server", "hooks", "--help"]);
    assert!(hooks.status.success());
    let hooks_text = stdout(&hooks);
    assert!(hooks_text.contains("<CODEX_HOME>/config.toml"), "{hooks_text}");
    assert!(!hooks_text.contains("..."), "unexpected truncation:\n{hooks_text}");
    assert_readable_widths(&hooks_text, 100);

    let turn = run_isolated(&["codex", "app-server", "turn", "-h"]);
    assert!(turn.status.success());
    let turn_text = stdout(&turn);
    assert!(turn_text.contains("Usage: harnctl codex app-server turn <COMMAND>"));
    assert!(turn_text.contains("events") && turn_text.contains("(+1 subcommand: stream)"));
    assert!(turn_text.contains("start") && turn_text.contains("steer"));
    assert!(!turn_text.contains("..."), "unexpected truncation:\n{turn_text}");
    assert_readable_widths(&turn_text, 100);
}

#[test]
fn prefix_commands_retain_leaf_help_expose_children_and_full_invocation_usage() {
    let events = run_isolated(&["codex", "app-server", "turn", "events", "--help"]);
    assert!(events.status.success(), "{}", stderr(&events));
    let events_text = stdout(&events);
    assert!(events_text.contains("Usage: harnctl codex app-server turn events"));
    assert!(events_text.contains("--socket <PATH>"));
    assert!(events_text.contains("--until-turn-end"));
    assert!(events_text.contains("Subcommands:"));
    assert!(events_text.contains("stream"));
    assert!(events_text.contains("harnctl codex app-server turn events <SUBCOMMAND> --help"));
    assert_readable_widths(&events_text, 160);

    let stream = run_isolated(&["codex", "app-server", "turn", "events", "stream", "--help"]);
    assert!(stream.status.success(), "{}", stderr(&stream));
    let stream_text = stdout(&stream);
    assert!(stream_text.contains("Usage: harnctl codex app-server turn events stream"));
    assert!(stream_text.contains("--turn <TURN_ID>"));
    assert!(!stream_text.contains("Subcommands:"));
    assert_readable_widths(&stream_text, 160);

    let print = run_isolated(&["claude", "cli", "print", "--help"]);
    assert!(print.status.success(), "{}", stderr(&print));
    let print_text = stdout(&print);
    assert!(print_text.contains("Usage: harnctl claude cli print"));
    assert!(print_text.contains("Subcommands:"));
    assert!(print_text.contains("stream"));
    assert_readable_widths(&print_text, 160);

    let launch = run_isolated(&["claude", "cli", "launch", "--help"]);
    assert!(launch.status.success(), "{}", stderr(&launch));
    let launch_text = stdout(&launch);
    assert!(launch_text.contains("Usage: harnctl claude cli launch"));
    assert!(launch_text.contains("Distinct session UUID for the forked session"));
    assert!(launch_text.contains("[CLAUDE_ARGS]..."));
    assert_readable_widths(&launch_text, 160);

    let bindings = run_isolated(&["claude", "bindings", "--help"]);
    assert!(bindings.status.success(), "{}", stderr(&bindings));
    let bindings_text = stdout(&bindings);
    assert!(bindings_text.contains("Usage: harnctl claude bindings"));
    assert!(bindings_text.contains("--summary"));
    assert!(bindings_text.contains("[PATH]..."));
    assert!(bindings_text.contains("--instance <ID>"));
    assert_readable_widths(&bindings_text, 160);
}

#[test]
fn completions_and_scoped_bindings_dispatch_cleanly() {
    for shell in ["bash", "zsh", "fish"] {
        let out = run_isolated(&["completions", shell]);
        assert!(out.status.success(), "{shell}: {}", stderr(&out));
        assert!(!stdout(&out).trim().is_empty(), "{shell} output empty");
    }
    let bad_shell = run_isolated(&["completions", "tcsh"]);
    assert!(!bad_shell.status.success());

    let dir = TempDir::new("bindings-dispatch");
    for (bin, ver) in [
        ("claude", format!("{} (Claude Code)", env!("CLAUDE_REVISION"))),
        ("codex", format!("codex-cli {}", env!("CODEX_REVISION"))),
        ("agy", env!("ANTIGRAVITY_REVISION").to_owned()),
    ] {
        let path = dir.0.join(bin);
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then printf '%s\\n' '{ver}'; exit 0; fi\nexit 99\n"
        );
        fs::write(&path, script).expect("write fake harness");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod fake");
    }
    let out = Command::new(BIN)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", dir.0.display()))
        .args(["codex", "bindings", "--summary", "app-server", "turn"])
        .output()
        .expect("run harnctl");
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("app-server turn events"), "{text}");
    assert!(!text.contains("cli launch"), "{text}");

    let claude_out = Command::new(BIN)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", dir.0.display()))
        .args(["claude", "bindings", "--summary", "cli", "print"])
        .output()
        .expect("run harnctl");
    assert!(claude_out.status.success(), "stderr: {}", stderr(&claude_out));
    let claude_text = stdout(&claude_out);
    assert!(claude_text.contains("cli print"), "{claude_text}");
    assert!(!claude_text.contains("sdk query"), "{claude_text}");
}

#[test]
fn passthrough_preserves_help_flag_after_separator() {
    let dir = TempDir::new("passthrough");
    let log_file = dir.0.join("claude.args");
    let fake_claude = dir.0.join("claude");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\nexit 0\n",
        log_file.display()
    );
    fs::write(&fake_claude, script).expect("write fake claude");
    fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o700)).expect("chmod fake");

    let out = Command::new(BIN)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", dir.0.display()))
        .args(["claude", "cli", "launch", "--", "--help"])
        .output()
        .expect("run harnctl");
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(out.stdout.is_empty(), "expected exec passthrough, got stdout:\n{}", stdout(&out));
    assert_eq!(fs::read_to_string(&log_file).unwrap().trim(), "--help");
}

#[test]
fn diagnostics_guide_unknown_harness_groups_commands_and_flag_typos() {
    let bad_harness = run_isolated(&["claud"]);
    assert!(!bad_harness.status.success());
    assert!(bad_harness.stdout.is_empty());
    let err = stderr(&bad_harness);
    assert!(err.contains("unknown harness") && err.contains("claude") && err.contains("harnctl --help"), "{err}");

    let bad_comp = run_isolated(&["complet"]);
    assert!(!bad_comp.status.success());
    let err = stderr(&bad_comp);
    assert!(err.contains("completions") && err.contains("harnctl --help"), "{err}");

    let bad_root_flag = run_isolated(&["--hlep"]);
    assert!(!bad_root_flag.status.success());
    let err = stderr(&bad_root_flag);
    assert!(err.contains("--help") && err.contains("harnctl --help"), "{err}");

    let harness_version = run_isolated(&["claude", "--version"]);
    assert!(!harness_version.status.success());
    let err = stderr(&harness_version);
    assert!(err.contains("harnctl --version") && err.contains("harnctl claude --help"), "{err}");

    let bad_trace = run_isolated(&["codex", "--trce"]);
    assert!(!bad_trace.status.success());
    let err = stderr(&bad_trace);
    assert!(err.contains("--trace") && err.contains("harnctl codex --help"), "{err}");

    let incomplete = run_isolated(&["antigravity", "acp"]);
    assert!(!incomplete.status.success());
    assert!(incomplete.stdout.is_empty());
    let err = stderr(&incomplete);
    assert!(
        err.contains("missing subcommand") && err.contains("harnctl antigravity acp --help"),
        "{err}"
    );

    let group_typo = run_isolated(&["codex", "app-server", "trun"]);
    assert!(!group_typo.status.success());
    let err = stderr(&group_typo);
    assert!(
        err.contains("unknown command")
            && err.contains("app-server turn")
            && err.contains("harnctl codex app-server --help"),
        "{err}"
    );

    let group_typo_help = run_isolated(&["codex", "app-server", "trun", "--help"]);
    assert!(!group_typo_help.status.success());
    let err = stderr(&group_typo_help);
    assert!(
        err.contains("unknown interface or command")
            && err.contains("app-server turn")
            && err.contains("harnctl codex app-server --help"),
        "{err}"
    );

    let unprefixed = run_isolated(&["codex", "hooks", "session-start", "--help"]);
    assert!(!unprefixed.status.success());
    let err = stderr(&unprefixed);
    assert!(
        err.contains("unknown interface or command")
            && err.contains("app-server hooks session-start")
            && err.contains("harnctl codex --help"),
        "{err}"
    );

    let flag_typo = run_isolated(&["claude", "cli", "launch", "--modl", "sonnet"]);
    assert!(!flag_typo.status.success());
    let err = stderr(&flag_typo);
    assert!(
        err.contains("--model")
            && err.contains("--")
            && err.contains("harnctl claude cli launch --help"),
        "{err}"
    );

    let subcmd_typo = run_isolated(&["codex", "app-server", "turn", "events", "strem"]);
    assert!(!subcmd_typo.status.success());
    let err = stderr(&subcmd_typo);
    assert!(
        err.contains("stream") && err.contains("harnctl codex app-server turn events --help"),
        "{err}"
    );

    let missing_req = run_isolated(&["codex", "app-server", "turn", "events"]);
    assert!(!missing_req.status.success());
    let err = stderr(&missing_req);
    assert!(
        err.contains("required arguments were not provided")
            && err.contains("Usage: harnctl codex app-server turn events")
            && err.contains("harnctl codex app-server turn events --help"),
        "{err}"
    );
}
