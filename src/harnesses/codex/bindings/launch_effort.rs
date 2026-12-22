use crate::core::{Result, contract::option};
use clap::Arg;
use std::process::Command;

pub(super) const LEVELS: [&str; 9] = [
    "none",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
];

pub(super) fn argument() -> Arg {
    option("effort", "LEVEL")
        .value_parser(LEVELS)
        .help("Select initial reasoning effort via `-c model_reasoning_effort=<LEVEL>`")
}

pub(super) fn parse(matches: &crate::core::Inputs) -> Option<&str> {
    matches.text("effort").map(String::as_str)
}

fn config_override_targets_effort(raw: &str) -> bool {
    raw.split_once('=')
        .is_some_and(|(key, _)| key.trim() == "model_reasoning_effort")
}

pub(super) fn check_native_conflict(
    arg: &str,
    flag: &str,
    inline_val: Option<&str>,
    next_val: Option<&str>,
) -> Result<()> {
    if flag == "--effort" {
        return Err("cannot override --effort".into());
    }
    if matches!(flag, "-c" | "--config") {
        let val = inline_val.or(next_val);
        if val.is_some_and(config_override_targets_effort) {
            return Err("cannot override --effort via config override".into());
        }
    } else if arg.starts_with("-c") && !arg.starts_with("--") {
        let rest = arg[2..].strip_prefix('=').unwrap_or(&arg[2..]);
        if config_override_targets_effort(rest) {
            return Err("cannot override --effort via config override".into());
        }
    }
    Ok(())
}

pub(super) fn apply(cmd: &mut Command, level: &str) {
    cmd.args(["-c", &format!("model_reasoning_effort={level}")]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_match_official_reasoning_effort_variants() {
        let cmd = clap::Command::new("cli launch").arg(argument());
        for level in LEVELS {
            let matches = cmd
                .clone()
                .try_get_matches_from(["cli launch", "--effort", level]).map(crate::core::Inputs::from)
                .unwrap();
            assert_eq!(parse(&matches), Some(level));
        }
        for bad in ["", " ", "HIGH", "fast", "auto", "-high", "high\n"] {
            assert!(
                cmd.clone()
                    .try_get_matches_from(["cli launch", "--effort", bad])
                    .is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn conflict_guards_reject_conflicting_config_overrides_only() {
        for (arg, flag, inline_val, next_val) in [
            ("--effort", "--effort", None, Some("low")),
            ("--effort=low", "--effort", Some("low"), None),
            ("-c", "-c", None, Some("model_reasoning_effort=low")),
            ("-c", "-c", None, Some("model_reasoning_effort = low")),
            (
                "--config",
                "--config",
                None,
                Some("model_reasoning_effort=low"),
            ),
            (
                "--config=model_reasoning_effort=low",
                "--config",
                Some("model_reasoning_effort=low"),
                None,
            ),
            (
                "-cmodel_reasoning_effort=low",
                "-cmodel_reasoning_effort",
                Some("low"),
                None,
            ),
            (
                "-c=model_reasoning_effort=low",
                "-c",
                Some("model_reasoning_effort=low"),
                None,
            ),
        ] {
            assert!(
                check_native_conflict(arg, flag, inline_val, next_val).is_err(),
                "{arg} {next_val:?}"
            );
        }

        for (arg, flag, inline_val, next_val) in [
            ("-c", "-c", None, Some("model=gpt-5.4")),
            ("-c", "-c", None, Some("model_reasoning_summary=concise")),
            ("-c", "-c", None, Some("note=model_reasoning_effort=high")),
            ("--no-daemon", "--no-daemon", None, None),
        ] {
            assert!(
                check_native_conflict(arg, flag, inline_val, next_val).is_ok(),
                "{arg} {next_val:?}"
            );
        }
    }

    #[test]
    fn apply_emits_official_config_override() {
        let mut cmd = Command::new("codex");
        apply(&mut cmd, "xhigh");
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            ["-c", "model_reasoning_effort=xhigh"]
        );
    }
}
