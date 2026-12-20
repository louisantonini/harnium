use super::{HOOK_REGISTRATION_RESPONSE, HookEvent, register_event, session_start_args};
use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};
use clap::ArgMatches;

const APP_SERVER_PRE_TOOL_USE: &[Implementation] = &[Implementation {
    id: "app-server",
    interface: "App Server (stdio)",
    custom: false,
    target: Target::Library(register_pre_tool_use),
    tested: None,
}
.tested_on(
    "0.179.0",
    "tests/codex_hook_control.py",
    "disposable stdio App Server hook registration/approval and isolated Codex 0.179.0 PreToolUse veto vs allow enforcement against local mock Responses endpoint",
)];

const APP_SERVER_SESSION_END: &[Implementation] = &[Implementation {
    id: "app-server",
    interface: "App Server (stdio)",
    custom: false,
    target: Target::Library(register_session_end),
    tested: None,
}
.tested_on(
    "0.179.0",
    "tests/codex_hook_control.py",
    "disposable stdio App Server hook registration/approval and isolated Codex 0.179.0 SessionEnd teardown observation against local mock Responses endpoint",
)];

pub const PRE_TOOL_USE_VETO: Operation = Operation::new(
    "hooks.pre_tool_use.veto",
    "Register and confirm a PreToolUse command hook (matched on canonical tool_name and compatibility aliases such as Write/Edit for apply_patch and Agent for spawn_agent) that can veto tool calls via permissionDecision: \"deny\", decision: \"block\", exit code 2, or onFailure: \"block\" via disposable stdio App Server.",
    "hooks/src/events/pre_tool_use.rs#parse_completed; core/src/tools/registry.rs#apply_pre_tool_use",
    APP_SERVER_PRE_TOOL_USE,
)
.bind(Contract {
    path: "app-server hooks pre-tool-use",
    args: session_start_args,
    effect: Effect::Edit,
    response: Response::Json(HOOK_REGISTRATION_RESPONSE),
});

pub const SESSION_END_OBSERVE: Operation = Operation::new(
    "hooks.session_end.observe",
    "Register and confirm a SessionEnd command hook that observes session teardown (matched against \"other\"; timeout clamped to 1..=3s, default 1s; no veto or context injection) via disposable stdio App Server.",
    "hooks/src/events/session_end.rs#run; core/src/hook_runtime.rs#run_session_end_hooks",
    APP_SERVER_SESSION_END,
)
.bind(Contract {
    path: "app-server hooks session-end",
    args: session_start_args,
    effect: Effect::Edit,
    response: Response::Json(HOOK_REGISTRATION_RESPONSE),
});

pub fn register_pre_tool_use(args: &ArgMatches) -> Result<Output> {
    register_event(HookEvent::PreToolUse, args)
}

pub fn register_session_end(args: &ArgMatches) -> Result<Output> {
    register_event(HookEvent::SessionEnd, args)
}

#[cfg(test)]
mod tests {
    use super::super::RegistrationSpec;
    use super::*;

    fn parse_pre_tool_use(argv: &[&str]) -> Result<RegistrationSpec> {
        let matches = PRE_TOOL_USE_VETO
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server hooks pre-tool-use").chain(argv.iter().copied()),
            )?;
        RegistrationSpec::from_matches(HookEvent::PreToolUse, &matches)
    }

    fn parse_session_end(argv: &[&str]) -> Result<RegistrationSpec> {
        let matches = SESSION_END_OBSERVE
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server hooks session-end").chain(argv.iter().copied()),
            )?;
        RegistrationSpec::from_matches(HookEvent::SessionEnd, &matches)
    }

    #[test]
    fn contracts_bind_expected_paths_and_implementations() {
        assert_eq!(PRE_TOOL_USE_VETO.name, "hooks.pre_tool_use.veto");
        assert_eq!(
            PRE_TOOL_USE_VETO.contract.unwrap().path,
            "app-server hooks pre-tool-use"
        );
        assert!(PRE_TOOL_USE_VETO.implemented());

        assert_eq!(SESSION_END_OBSERVE.name, "hooks.session_end.observe");
        assert_eq!(
            SESSION_END_OBSERVE.contract.unwrap().path,
            "app-server hooks session-end"
        );
        assert!(SESSION_END_OBSERVE.implemented());
    }

    #[test]
    fn rejects_invalid_hook_control_inputs() {
        let tmp = std::env::temp_dir();
        let tmp_str = tmp.to_str().unwrap();

        assert!(parse_pre_tool_use(&[]).is_err());
        assert!(parse_pre_tool_use(&["--command", "echo hi"]).is_err());
        assert!(
            parse_pre_tool_use(&[
                "--codex-home",
                "/nonexistent/codex/home",
                "--command",
                "echo hi",
            ])
            .is_err()
        );
        assert!(parse_pre_tool_use(&["--codex-home", tmp_str, "--command", "   "]).is_err());
        assert!(
            parse_pre_tool_use(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--matcher",
                "  ",
            ])
            .is_err()
        );
        assert!(
            parse_pre_tool_use(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--timeout",
                "0",
            ])
            .is_err()
        );
        assert!(
            parse_pre_tool_use(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo hi",
                "--timeout",
                "3601",
            ])
            .is_err()
        );

        assert!(parse_session_end(&["--codex-home", tmp_str, "--command", ""]).is_err());
        assert!(
            parse_session_end(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo bye",
                "--timeout",
                "0",
            ])
            .is_err()
        );
        assert!(
            parse_session_end(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo bye",
                "--timeout",
                "4",
            ])
            .is_err()
        );
    }

    #[test]
    fn parses_valid_hook_control_inputs_and_timeout_bounds() {
        let tmp = std::env::temp_dir();
        let tmp_str = tmp.to_str().unwrap();

        let ptu = parse_pre_tool_use(&[
            "--codex-home",
            tmp_str,
            "--command",
            "python3 veto.py",
            "--matcher",
            "Bash",
            "--project",
            tmp_str,
            "--trust",
        ])
        .unwrap();
        assert_eq!(ptu.event, HookEvent::PreToolUse);
        assert_eq!(ptu.command, "python3 veto.py");
        assert_eq!(ptu.matcher.as_deref(), Some("Bash"));
        assert_eq!(ptu.timeout_sec, 10);
        assert!(ptu.trust);

        let se_default = parse_session_end(&[
            "--codex-home",
            tmp_str,
            "--command",
            "python3 end.py",
            "--project",
            tmp_str,
        ])
        .unwrap();
        assert_eq!(se_default.event, HookEvent::SessionEnd);
        assert_eq!(se_default.command, "python3 end.py");
        assert_eq!(se_default.matcher, None);
        assert_eq!(se_default.timeout_sec, 1);
        assert!(!se_default.trust);

        let se_max = parse_session_end(&[
            "--codex-home",
            tmp_str,
            "--command",
            "python3 end.py",
            "--matcher",
            "^other$",
            "--timeout",
            "3",
            "--expected-version",
            "v2",
            "--trust",
        ])
        .unwrap();
        assert_eq!(se_max.matcher.as_deref(), Some("^other$"));
        assert_eq!(se_max.timeout_sec, 3);
        assert_eq!(se_max.expected_version.as_deref(), Some("v2"));
        assert!(se_max.trust);
    }
}
