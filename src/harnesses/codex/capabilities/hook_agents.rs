//! Codex `SubagentStart` and `SubagentStop` lifecycle observation hook registration via
//! disposable stdio App Server (`0.179.0`).
//!
//! Registers command hooks under `hooks.SubagentStart` and `hooks.SubagentStop` in the explicit
//! `--codex-home` user config layer, supports optional `agent_type` regex `--matcher` scoping,
//! enforces opt-in `--trust`, and confirms registration via `hooks/list` readback. This module
//! claims lifecycle observation only; context injection (`hooks.subagent_start.inject_context`)
//! and continuation/stop control (`hooks.subagent_stop.continue_work`, `hooks.subagent_stop.stop`)
//! remain unimplemented.

use super::{HOOK_REGISTRATION_RESPONSE, HookEvent, matcher_hook_args, register_hook_event};
use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};
use clap::ArgMatches;

const APP_SERVER_SUBAGENT_START: &[Implementation] = &[Implementation {
    id: "app-server",
    interface: "App Server (stdio)",
    custom: false,
    target: Target::Library(register_subagent_start),
    tested: None,
}
.tested_on(
    "0.179.0",
    "tests/codex_hook_agents.py",
    "disposable stdio App Server SubagentStart hook registration/approval and isolated Codex 0.179.0 subagent start observation against local mock Responses endpoint",
)];

const APP_SERVER_SUBAGENT_STOP: &[Implementation] = &[Implementation {
    id: "app-server",
    interface: "App Server (stdio)",
    custom: false,
    target: Target::Library(register_subagent_stop),
    tested: None,
}
.tested_on(
    "0.179.0",
    "tests/codex_hook_agents.py",
    "disposable stdio App Server SubagentStop hook registration/approval and isolated Codex 0.179.0 subagent stop observation against local mock Responses endpoint",
)];

pub const SUBAGENT_START_OBSERVE: Operation = Operation::new(
    "hooks.subagent_start.observe",
    "Register and confirm a SubagentStart command hook matched against agent_type via disposable stdio App Server to observe newly spawned or forked subagents (observation only; internal/system subagents skipped).",
    "hooks/src/events/session_start.rs#run; core/src/hook_runtime.rs#run_pending_session_start_hooks; hooks/src/schema.rs#SubagentStartCommandInput",
    APP_SERVER_SUBAGENT_START,
)
.bind(Contract {
    path: "app-server hooks subagent-start",
    args: matcher_hook_args,
    effect: Effect::Edit,
    response: Response::Json(HOOK_REGISTRATION_RESPONSE),
});

pub const SUBAGENT_STOP_OBSERVE: Operation = Operation::new(
    "hooks.subagent_stop.observe",
    "Register and confirm a SubagentStop command hook matched against agent_type via disposable stdio App Server to observe subagent turn completion (observation only; internal/system subagents skipped).",
    "hooks/src/events/stop.rs#run; core/src/hook_runtime.rs#run_stop_hooks; hooks/src/schema.rs#SubagentStopCommandInput",
    APP_SERVER_SUBAGENT_STOP,
)
.bind(Contract {
    path: "app-server hooks subagent-stop",
    args: matcher_hook_args,
    effect: Effect::Edit,
    response: Response::Json(HOOK_REGISTRATION_RESPONSE),
});

pub fn register_subagent_start(args: &ArgMatches) -> Result<Output> {
    register_hook_event(HookEvent::SubagentStart, args)
}

pub fn register_subagent_stop(args: &ArgMatches) -> Result<Output> {
    register_hook_event(HookEvent::SubagentStop, args)
}

#[cfg(test)]
mod tests {
    use super::super::{
        DEFAULT_TIMEOUT_SEC, INVENTORY, RegistrationSpec, extract_user_config_snapshot,
        find_registered_hook, hook_state_key_path, parse_listed_hook,
    };
    use super::*;
    use serde_json::json;

    fn parse_subagent_start(argv: &[&str]) -> Result<RegistrationSpec> {
        let matches = SUBAGENT_START_OBSERVE
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server hooks subagent-start").chain(argv.iter().copied()),
            )?;
        RegistrationSpec::from_matches(HookEvent::SubagentStart, &matches)
    }

    fn parse_subagent_stop(argv: &[&str]) -> Result<RegistrationSpec> {
        let matches = SUBAGENT_STOP_OBSERVE
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server hooks subagent-stop").chain(argv.iter().copied()),
            )?;
        RegistrationSpec::from_matches(HookEvent::SubagentStop, &matches)
    }

    #[test]
    fn operation_contracts_bind_subagent_observation_only() {
        assert_eq!(SUBAGENT_START_OBSERVE.name, "hooks.subagent_start.observe");
        assert_eq!(SUBAGENT_STOP_OBSERVE.name, "hooks.subagent_stop.observe");
        assert!(SUBAGENT_START_OBSERVE.implemented());
        assert!(SUBAGENT_STOP_OBSERVE.implemented());

        let start_contract = SUBAGENT_START_OBSERVE.contract.unwrap();
        assert_eq!(start_contract.path, "app-server hooks subagent-start");
        assert!(matches!(start_contract.effect, Effect::Edit));

        let stop_contract = SUBAGENT_STOP_OBSERVE.contract.unwrap();
        assert_eq!(stop_contract.path, "app-server hooks subagent-stop");
        assert!(matches!(stop_contract.effect, Effect::Edit));

        for name in [
            "hooks.subagent_start.inject_context",
            "hooks.subagent_stop.continue_work",
            "hooks.subagent_stop.stop",
        ] {
            let op = INVENTORY
                .iter()
                .find(|op| op.name == name)
                .expect("discovered operation present");
            assert!(!op.implemented(), "{name} should stay unimplemented");
        }
    }

    #[test]
    fn parses_valid_subagent_hook_inputs_with_and_without_matcher() {
        let tmp = std::env::temp_dir();
        let tmp_str = tmp.to_str().unwrap();

        let start = parse_subagent_start(&[
            "--codex-home",
            tmp_str,
            "--command",
            "python3 start_obs.py",
            "--matcher",
            "^worker$",
            "--timeout",
            "15",
            "--project",
            tmp_str,
            "--expected-version",
            "v1",
            "--trust",
        ])
        .unwrap();
        assert_eq!(start.event, HookEvent::SubagentStart);
        assert_eq!(start.command, "python3 start_obs.py");
        assert_eq!(start.matcher.as_deref(), Some("^worker$"));
        assert_eq!(start.timeout_sec, 15);
        assert_eq!(start.expected_version.as_deref(), Some("v1"));
        assert!(start.trust);

        let stop = parse_subagent_stop(&[
            "--codex-home",
            tmp_str,
            "--command",
            "python3 stop_obs.py",
            "--project",
            tmp_str,
        ])
        .unwrap();
        assert_eq!(stop.event, HookEvent::SubagentStop);
        assert_eq!(stop.command, "python3 stop_obs.py");
        assert_eq!(stop.matcher, None);
        assert_eq!(stop.timeout_sec, DEFAULT_TIMEOUT_SEC);
        assert!(!stop.trust);
    }

    #[test]
    fn rejects_invalid_subagent_hook_inputs() {
        let tmp = std::env::temp_dir();
        let tmp_str = tmp.to_str().unwrap();

        for bad in [
            vec![],
            vec!["--command", "echo hi"],
            vec![
                "--codex-home",
                "/nonexistent/codex/home",
                "--command",
                "echo hi",
            ],
            vec!["--codex-home", tmp_str, "--command", "   "],
            vec!["--codex-home", tmp_str, "--command", "echo\nhi"],
            vec![
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--matcher",
                "   ",
            ],
            vec![
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--matcher",
                "bad\nregex",
            ],
            vec![
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--timeout",
                "0",
            ],
            vec![
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--timeout",
                "3601",
            ],
            vec![
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--timeout",
                "abc",
            ],
            vec![
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--expected-version",
                "   ",
            ],
            vec![
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--project",
                "/nonexistent/codex/dir",
            ],
        ] {
            assert!(parse_subagent_start(&bad).is_err(), "{bad:?}");
            assert!(parse_subagent_stop(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn extracts_existing_subagent_groups_and_detects_disabled_hooks() {
        let raw = json!({
            "config": { "features": { "hooks": true } },
            "layers": [
                {
                    "name": { "type": "user", "file": "/tmp/codex/config.toml", "profile": null },
                    "version": "v2",
                    "config": {
                        "hooks": {
                            "SubagentStart": [
                                { "matcher": "^explorer$", "hooks": [{ "type": "command", "command": "echo start" }] }
                            ],
                            "SubagentStop": [
                                { "matcher": "^worker$", "hooks": [{ "type": "command", "command": "echo stop" }] }
                            ]
                        }
                    }
                }
            ]
        });
        let start_snap = extract_user_config_snapshot(&raw, HookEvent::SubagentStart).unwrap();
        assert_eq!(start_snap.existing_groups.len(), 1);
        assert!(!start_snap.hooks_explicitly_disabled);

        let stop_snap = extract_user_config_snapshot(&raw, HookEvent::SubagentStop).unwrap();
        assert_eq!(stop_snap.existing_groups.len(), 1);
        assert_eq!(stop_snap.version.as_deref(), Some("v2"));
    }

    #[test]
    fn matches_listed_subagent_hooks_and_formats_state_key() {
        let listed = vec![
            parse_listed_hook(&json!({
                "key": "user:config.toml:SubagentStart:0:0",
                "eventName": "subagentStart",
                "handlerType": "command",
                "command": "python3 start.py",
                "matcher": "^worker$",
                "timeoutSec": 10,
                "sourcePath": "/tmp/codex/config.toml",
                "displayOrder": 0,
                "enabled": true,
                "currentHash": "hash-start",
                "trustStatus": "untrusted"
            }))
            .unwrap(),
            parse_listed_hook(&json!({
                "key": "user:config.toml:SubagentStop:0:0",
                "eventName": "subagentStop",
                "handlerType": "command",
                "command": "python3 stop.py",
                "matcher": null,
                "timeoutSec": 10,
                "sourcePath": "/tmp/codex/config.toml",
                "displayOrder": 1,
                "enabled": true,
                "currentHash": "hash-stop",
                "trustStatus": "trusted"
            }))
            .unwrap(),
        ];

        let tmp = std::env::temp_dir().canonicalize().unwrap();
        let start_spec = RegistrationSpec {
            event: HookEvent::SubagentStart,
            codex_home: tmp.clone(),
            command: "python3 start.py".into(),
            matcher: Some("^worker$".into()),
            timeout_sec: 10,
            project: tmp.clone(),
            expected_version: None,
            trust: false,
        };
        let found_start = find_registered_hook(&listed, &start_spec, "/tmp/codex/config.toml")
            .expect("SubagentStart matched");
        assert_eq!(found_start.key, "user:config.toml:SubagentStart:0:0");
        assert_eq!(
            hook_state_key_path(&found_start.key, "trusted_hash"),
            r#"hooks.state."user:config.toml:SubagentStart:0:0".trusted_hash"#
        );

        let stop_spec = RegistrationSpec {
            event: HookEvent::SubagentStop,
            codex_home: tmp.clone(),
            command: "python3 stop.py".into(),
            matcher: None,
            timeout_sec: 10,
            project: tmp,
            expected_version: None,
            trust: true,
        };
        let found_stop = find_registered_hook(&listed, &stop_spec, "/tmp/codex/config.toml")
            .expect("SubagentStop matched");
        assert_eq!(found_stop.key, "user:config.toml:SubagentStop:0:0");
    }
}
