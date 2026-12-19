use crate::core::{Result, contract::option};
use clap::Arg;
use std::process::Command;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SessionTarget<'a> {
    Resume(&'a str),
    Fork(&'a str),
}

impl<'a> SessionTarget<'a> {
    fn subcommand(self) -> &'static str {
        match self {
            Self::Resume(_) => "resume",
            Self::Fork(_) => "fork",
        }
    }

    fn id(self) -> &'a str {
        match self {
            Self::Resume(id) | Self::Fork(id) => id,
        }
    }
}

pub(super) fn arguments() -> [Arg; 2] {
    [
        option("resume", "SESSION_ID")
            .conflicts_with("fork")
            .help("Resume an existing interactive session by explicit UUID"),
        option("fork", "SESSION_ID")
            .conflicts_with("resume")
            .help("Fork an existing interactive session by explicit UUID"),
    ]
}

pub(super) fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

pub(super) fn parse_target<'a>(matches: &'a clap::ArgMatches) -> Result<Option<SessionTarget<'a>>> {
    if let Some(id) = matches.get_one::<String>("resume") {
        if !is_uuid(id) {
            return Err("expected session UUID for --resume".into());
        }
        return Ok(Some(SessionTarget::Resume(id.as_str())));
    }
    if let Some(id) = matches.get_one::<String>("fork") {
        if !is_uuid(id) {
            return Err("expected session UUID for --fork".into());
        }
        return Ok(Some(SessionTarget::Fork(id.as_str())));
    }
    Ok(None)
}

pub(super) fn check_flag_conflict(target: SessionTarget<'_>, flag: &str) -> Result<()> {
    if matches!(
        flag,
        "--last" | "--all" | "--include-non-interactive" | "--resume" | "--fork"
    ) {
        return Err(format!(
            "conflicting session option '{flag}' cannot be combined with --{}",
            target.subcommand()
        )
        .into());
    }
    match target {
        SessionTarget::Resume(_) if flag == "--worktree" => {
            Err("--worktree is not supported with --resume".into())
        }
        SessionTarget::Fork(_) if matches!(flag, "--cloud" | "--env") => {
            Err(format!("{flag} is not supported with --fork").into())
        }
        _ => Ok(()),
    }
}

pub(super) fn apply(cmd: &mut Command, target: SessionTarget<'_>) {
    cmd.args([target.subcommand(), target.id()]);
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_ID: &str = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0";

    #[test]
    fn uuid_validation_accepts_canonical_and_rejects_malformed() {
        assert!(is_uuid(VALID_ID));
        assert!(is_uuid("019E72F4-E09A-70F2-B2C2-A153A57B8CC0"));
        for bad in [
            "",
            " ",
            "my-session",
            "--last",
            "019e72f4e09a70f2b2c2a153a57b8cc0",
            "019e72f4-e09a-70f2-b2c2-a153a57b8cc",
            "019e72f4-e09a-70f2-b2c2-a153a57b8cc00",
            "019e72f4-e09a-70f2-b2c2-a153a57b8ccg",
            "019e72f4_e09a_70f2_b2c2_a153a57b8cc0",
            " 019e72f4-e09a-70f2-b2c2-a153a57b8cc0",
        ] {
            assert!(!is_uuid(bad), "{bad:?}");
        }
    }

    #[test]
    fn conflict_guards_enforce_session_boundaries() {
        let resume = SessionTarget::Resume(VALID_ID);
        let fork = SessionTarget::Fork(VALID_ID);

        for flag in [
            "--last",
            "--all",
            "--include-non-interactive",
            "--resume",
            "--fork",
        ] {
            assert!(check_flag_conflict(resume, flag).is_err(), "resume {flag}");
            assert!(check_flag_conflict(fork, flag).is_err(), "fork {flag}");
        }

        assert!(check_flag_conflict(resume, "--worktree").is_err());
        assert!(check_flag_conflict(fork, "--worktree").is_ok());
        assert!(check_flag_conflict(fork, "--cloud").is_err());
        assert!(check_flag_conflict(fork, "--env").is_err());
        assert!(check_flag_conflict(resume, "--cloud").is_ok());
        assert!(check_flag_conflict(resume, "--no-daemon").is_ok());
        assert!(check_flag_conflict(fork, "--no-alt-screen").is_ok());
    }
}
