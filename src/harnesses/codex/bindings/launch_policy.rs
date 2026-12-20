use crate::core::{Result, contract::option};
use clap::Arg;
use std::process::Command;

pub(super) const SANDBOX_MODES: [&str; 3] = ["read-only", "workspace-write", "danger-full-access"];
pub(super) const APPROVAL_POLICIES: [&str; 2] = ["on-request", "never"];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct PolicySelection<'a> {
    pub(super) sandbox: Option<&'a str>,
    pub(super) approval_policy: Option<&'a str>,
}

pub(super) fn arguments() -> [Arg; 2] {
    [
        option("sandbox", "MODE")
            .value_parser(SANDBOX_MODES)
            .help("Select the shell command sandbox policy"),
        option("approval-policy", "POLICY")
            .value_parser(APPROVAL_POLICIES)
            .help("Configure when human approval is required"),
    ]
}

pub(super) fn parse(matches: &clap::ArgMatches) -> PolicySelection<'_> {
    PolicySelection {
        sandbox: matches.get_one::<String>("sandbox").map(String::as_str),
        approval_policy: matches
            .get_one::<String>("approval-policy")
            .map(String::as_str),
    }
}

fn config_override_targets_key(raw: &str, key_name: &str) -> bool {
    raw.split_once('=')
        .is_some_and(|(key, _)| key.trim() == key_name)
}

fn check_config_override(
    arg: &str,
    flag: &str,
    inline_val: Option<&str>,
    next_val: Option<&str>,
    key_name: &str,
    control_flag: &str,
) -> Result<()> {
    if matches!(flag, "-c" | "--config") {
        let val = inline_val.or(next_val);
        if val.is_some_and(|raw| config_override_targets_key(raw, key_name)) {
            return Err(format!("cannot override {control_flag} via config override").into());
        }
    } else if arg.starts_with("-c") && !arg.starts_with("--") {
        let rest = arg[2..].strip_prefix('=').unwrap_or(&arg[2..]);
        if config_override_targets_key(rest, key_name) {
            return Err(format!("cannot override {control_flag} via config override").into());
        }
    }
    Ok(())
}

fn is_incompatible_policy_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--approve-for-me"
            | "--not-so-yolo"
            | "--dangerously-bypass-approvals-and-sandbox"
            | "--yolo"
            | "--cloud"
            | "--env"
    )
}

pub(super) fn check_flag_conflict(
    policy: PolicySelection<'_>,
    arg: &str,
    flag: &str,
    inline_val: Option<&str>,
    next_val: Option<&str>,
) -> Result<()> {
    if policy.sandbox.is_some() {
        if flag == "--sandbox" || flag == "-s" || (arg.starts_with("-s") && !arg.starts_with("--"))
        {
            return Err("cannot override --sandbox".into());
        }
        check_config_override(arg, flag, inline_val, next_val, "sandbox_mode", "--sandbox")?;
        if is_incompatible_policy_flag(flag) {
            return Err(
                format!("conflicting option '{flag}' cannot be combined with --sandbox").into(),
            );
        }
    }
    if policy.approval_policy.is_some() {
        if flag == "--ask-for-approval"
            || flag == "-a"
            || (arg.starts_with("-a") && !arg.starts_with("--"))
        {
            return Err("cannot override --approval-policy".into());
        }
        check_config_override(
            arg,
            flag,
            inline_val,
            next_val,
            "approval_policy",
            "--approval-policy",
        )?;
        if is_incompatible_policy_flag(flag) {
            return Err(format!(
                "conflicting option '{flag}' cannot be combined with --approval-policy"
            )
            .into());
        }
    }
    Ok(())
}

pub(super) fn apply(cmd: &mut Command, policy: PolicySelection<'_>) {
    if let Some(sandbox) = policy.sandbox {
        cmd.args(["--sandbox", sandbox]);
    }
    if let Some(approval_policy) = policy.approval_policy {
        cmd.args(["--ask-for-approval", approval_policy]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_guards_reject_direct_and_bypass_overrides() {
        let sandbox = PolicySelection {
            sandbox: Some("read-only"),
            approval_policy: None,
        };
        for (arg, flag, inline, next) in [
            ("--sandbox", "--sandbox", None, Some("workspace-write")),
            (
                "--sandbox=workspace-write",
                "--sandbox",
                Some("workspace-write"),
                None,
            ),
            ("-s", "-s", None, Some("workspace-write")),
            ("-s=workspace-write", "-s", Some("workspace-write"), None),
            ("-sworkspace-write", "-sworkspace-write", None, None),
            ("-c", "-c", None, Some("sandbox_mode=workspace-write")),
            (
                "--config=sandbox_mode=read-only",
                "--config",
                Some("sandbox_mode=read-only"),
                None,
            ),
            (
                "-csandbox_mode=read-only",
                "-csandbox_mode=read-only",
                None,
                None,
            ),
            ("--approve-for-me", "--approve-for-me", None, None),
            ("--not-so-yolo", "--not-so-yolo", None, None),
            (
                "--dangerously-bypass-approvals-and-sandbox",
                "--dangerously-bypass-approvals-and-sandbox",
                None,
                None,
            ),
            ("--yolo", "--yolo", None, None),
            ("--cloud", "--cloud", None, None),
            ("--env", "--env", None, Some("env_1")),
        ] {
            assert!(
                check_flag_conflict(sandbox, arg, flag, inline, next).is_err(),
                "sandbox should reject {arg}"
            );
        }

        let approval = PolicySelection {
            sandbox: None,
            approval_policy: Some("on-request"),
        };
        for (arg, flag, inline, next) in [
            (
                "--ask-for-approval",
                "--ask-for-approval",
                None,
                Some("never"),
            ),
            (
                "--ask-for-approval=never",
                "--ask-for-approval",
                Some("never"),
                None,
            ),
            ("-a", "-a", None, Some("never")),
            ("-a=never", "-a", Some("never"), None),
            ("-anever", "-anever", None, None),
            ("-c", "-c", None, Some("approval_policy=never")),
            (
                "--config=approval_policy=never",
                "--config",
                Some("approval_policy=never"),
                None,
            ),
            (
                "-capproval_policy=never",
                "-capproval_policy=never",
                None,
                None,
            ),
            ("--approve-for-me", "--approve-for-me", None, None),
            ("--not-so-yolo", "--not-so-yolo", None, None),
            (
                "--dangerously-bypass-approvals-and-sandbox",
                "--dangerously-bypass-approvals-and-sandbox",
                None,
                None,
            ),
            ("--yolo", "--yolo", None, None),
            ("--cloud", "--cloud", None, None),
            ("--env", "--env", None, Some("env_1")),
        ] {
            assert!(
                check_flag_conflict(approval, arg, flag, inline, next).is_err(),
                "approval should reject {arg}"
            );
        }

        // Unrelated flags and config keys pass through cleanly.
        assert!(check_flag_conflict(sandbox, "--no-daemon", "--no-daemon", None, None).is_ok());
        assert!(check_flag_conflict(sandbox, "-c", "-c", None, Some("note=--sandbox")).is_ok());
        assert!(
            check_flag_conflict(approval, "-c", "-c", None, Some("note=--ask-for-approval"))
                .is_ok()
        );
    }
}
