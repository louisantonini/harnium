//! Codex `PreCompact` lifecycle hook registration over a disposable stdio App Server (`0.179.0`).
//!
//! Registers a synchronous `PreCompact` command handler in `--codex-home/config.toml` via
//! `config/read` + `config/batchWrite` + `hooks/list` (with optional `--trust` approval and
//! readback confirmation). At runtime, Codex invokes matching `PreCompact` handlers before
//! compaction runs (`trigger` = `"manual"` or `"auto"`): empty/plain stdout allows compaction,
//! while synchronous JSON `{"continue": false, "stopReason": "..."}` vetoes compaction before
//! any summarization request is issued (`TurnAborted`, no `additionalContext`).

use super::{
    HOOK_REGISTRATION_RESPONSE, HookEvent, RegistrationSpec, hook_registration_args,
    run_registration,
};
use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};
use clap::{Arg, ArgMatches};

pub const APP_SERVER_PRE_COMPACT: &[Implementation] = &[Implementation {
    id: "app-server",
    interface: "App Server (stdio)",
    custom: false,
    target: Target::Library(register_pre_compact),
    tested: None,
}
.tested_on(
    "0.179.0",
    "tests/codex_hook_compact.py",
    "disposable stdio App Server PreCompact registration/approval and isolated Codex 0.179.0 manual compaction observation and continue=false veto against local mock Responses endpoint",
)];

pub fn pre_compact_args() -> Vec<Arg> {
    hook_registration_args(true)
}

pub const PRE_COMPACT_VETO: Operation = Operation::new(
    "hooks.pre_compact.veto",
    "Register and confirm a PreCompact command hook via disposable stdio App Server to observe compaction triggers or abort compaction before it runs (synchronous continue: false; no additionalContext).",
    "hooks/src/events/compact.rs#run_pre; core/src/compact.rs#run_pre_compact_hooks",
    APP_SERVER_PRE_COMPACT,
)
.bind(Contract {
    path: "app-server hooks pre-compact",
    args: pre_compact_args,
    effect: Effect::Edit,
    response: Response::Json(HOOK_REGISTRATION_RESPONSE),
});

pub fn register_pre_compact(args: &ArgMatches) -> Result<Output> {
    let spec = RegistrationSpec::from_matches(HookEvent::PreCompact, args)?;
    run_registration(&spec)
}

#[cfg(test)]
mod tests {
    use super::super::extract_user_config_snapshot;
    use super::*;
    use serde_json::json;

    fn parse_pre_compact(argv: &[&str]) -> Result<RegistrationSpec> {
        let matches = PRE_COMPACT_VETO
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server hooks pre-compact").chain(argv.iter().copied()),
            )?;
        RegistrationSpec::from_matches(HookEvent::PreCompact, &matches)
    }

    #[test]
    fn rejects_invalid_pre_compact_registration_inputs() {
        let tmp = std::env::temp_dir();
        let tmp_str = tmp.to_str().unwrap();
        assert!(parse_pre_compact(&[]).is_err());
        assert!(parse_pre_compact(&["--command", "echo ok"]).is_err());
        assert!(
            parse_pre_compact(&[
                "--codex-home",
                "/nonexistent/codex/home",
                "--command",
                "echo ok"
            ])
            .is_err()
        );
        assert!(parse_pre_compact(&["--codex-home", tmp_str, "--command", "   "]).is_err());
        assert!(parse_pre_compact(&["--codex-home", tmp_str, "--command", "echo\nok"]).is_err());
        assert!(
            parse_pre_compact(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo ok",
                "--matcher",
                "  "
            ])
            .is_err()
        );
        assert!(
            parse_pre_compact(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo ok",
                "--timeout",
                "0"
            ])
            .is_err()
        );
        assert!(
            parse_pre_compact(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo ok",
                "--timeout",
                "3601"
            ])
            .is_err()
        );
        assert!(
            parse_pre_compact(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo ok",
                "--project",
                "/nonexistent/codex/dir"
            ])
            .is_err()
        );
        assert!(
            parse_pre_compact(&[
                "--codex-home",
                tmp_str,
                "--command",
                "echo ok",
                "--expected-version",
                "  "
            ])
            .is_err()
        );
    }

    #[test]
    fn parses_valid_pre_compact_registration_inputs() {
        let tmp = std::env::temp_dir();
        let tmp_str = tmp.to_str().unwrap();
        let spec = parse_pre_compact(&[
            "--codex-home",
            tmp_str,
            "--command",
            "python3 pre_compact.py",
            "--matcher",
            "^manual$",
            "--timeout",
            "15",
            "--project",
            tmp_str,
            "--expected-version",
            "v2",
            "--trust",
        ])
        .unwrap();
        assert_eq!(spec.event, HookEvent::PreCompact);
        assert_eq!(spec.command, "python3 pre_compact.py");
        assert_eq!(spec.matcher.as_deref(), Some("^manual$"));
        assert_eq!(spec.timeout_sec, 15);
        assert_eq!(spec.expected_version.as_deref(), Some("v2"));
        assert!(spec.trust);
    }

    #[test]
    fn extracts_existing_pre_compact_groups() {
        let raw = json!({
            "config": {},
            "origins": {},
            "layers": [
                {
                    "name": { "type": "user", "file": "/tmp/codex/config.toml", "profile": null },
                    "version": "v3",
                    "config": {
                        "hooks": {
                            "PreCompact": [
                                { "matcher": "^auto$", "hooks": [{ "type": "command", "command": "echo auto" }] }
                            ]
                        }
                    },
                    "disabledReason": null
                }
            ]
        });
        let snap = extract_user_config_snapshot(&raw, HookEvent::PreCompact).unwrap();
        assert_eq!(snap.file_path.as_deref(), Some("/tmp/codex/config.toml"));
        assert_eq!(snap.version.as_deref(), Some("v3"));
        assert_eq!(snap.existing_groups.len(), 1);
    }
}
