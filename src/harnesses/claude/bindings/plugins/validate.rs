use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use std::process::Command;

pub(super) const BINDING: Binding = Binding::new(
    "cli.plugin.validate",
    "PATH [--strict] [--profile NAME]  Validate manifests or a directory of plugin components as JSON",
    "claude plugin validate --help",
    &Implementation::cli(Target::Global(handle)),
)
.bind(Contract {
    path: "cli plugin validate",
    args: || {
        vec![
            positional("PATH").help(
                "Path to a plugin/marketplace manifest or directory of skills, agents, and commands",
            ),
            flag("strict").help("Treat validation warnings as errors (exit non-zero)"),
            option("profile", "NAME").help("Validation profile to enforce (e.g. directory)"),
        ]
    },
    effect: Effect::Read,
    response: Response::Native("JSON and validation exit status"),
});

fn handle(args: &[String]) -> Result<Output> {
    let native_args = build_args(args)?;
    let mut cmd = Command::new("claude");
    cmd.args(native_args);
    Ok(Output::Exec(cmd))
}

fn build_args(args: &[String]) -> Result<Vec<&str>> {
    let mut path: Option<&str> = None;
    let mut strict = false;
    let mut profile: Option<&str> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--strict" {
            if strict {
                return Err("duplicate --strict option".into());
            }
            strict = true;
        } else if arg == "--profile" {
            if profile.is_some() {
                return Err("duplicate --profile option".into());
            }
            i += 1;
            let Some(value) = args.get(i).map(String::as_str) else {
                return Err("missing value for --profile".into());
            };
            validate_value(value, "--profile")?;
            profile = Some(value);
        } else if let Some(value) = arg.strip_prefix("--profile=") {
            if profile.is_some() {
                return Err("duplicate --profile option".into());
            }
            validate_value(value, "--profile")?;
            profile = Some(value);
        } else if arg.starts_with('-') {
            return Err(format!("unexpected option {arg:?}").into());
        } else if arg.is_empty() {
            return Err("expected a non-empty PATH".into());
        } else if path.is_some() {
            return Err("unexpected extra argument".into());
        } else {
            path = Some(arg);
        }
        i += 1;
    }

    let Some(path) = path else {
        return Err("expected cli plugin validate PATH [--strict] [--profile NAME]".into());
    };

    let mut native = vec!["plugin", "validate", "--json", path];
    if strict {
        native.push("--strict");
    }
    if let Some(name) = profile {
        native.extend(["--profile", name]);
    }
    Ok(native)
}

fn validate_value(value: &str, flag: &str) -> Result<()> {
    if value.is_empty() || value.starts_with('-') {
        return Err(format!("expected a value for {flag}").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn builds_valid_native_arguments() {
        assert_eq!(
            build_args(&args(&["./plugin"])).unwrap(),
            ["plugin", "validate", "--json", "./plugin"]
        );
        assert_eq!(
            build_args(&args(&["./plugin", "--strict"])).unwrap(),
            ["plugin", "validate", "--json", "./plugin", "--strict"]
        );
        assert_eq!(
            build_args(&args(&["./plugin", "--profile", "prod"])).unwrap(),
            [
                "plugin",
                "validate",
                "--json",
                "./plugin",
                "--profile",
                "prod"
            ]
        );
        assert_eq!(
            build_args(&args(&["--strict", "--profile=prod", "./plugin"])).unwrap(),
            [
                "plugin",
                "validate",
                "--json",
                "./plugin",
                "--strict",
                "--profile",
                "prod"
            ]
        );
    }

    #[test]
    fn rejects_invalid_args() {
        for raw in [
            &[][..],
            &[""],
            &["--strict"],
            &["-p"],
            &["--json"],
            &["--", "./plugin"],
            &["./a", "./b"],
            &["./plugin", "--unknown"],
            &["./plugin", "--strict", "--strict"],
            &["./plugin", "--profile"],
            &["./plugin", "--profile="],
            &["./plugin", "--profile", ""],
            &["./plugin", "--profile", "--strict"],
            &["./plugin", "--profile=-x"],
            &["./plugin", "--profile", "a", "--profile", "b"],
            &["./plugin", "--profile=a", "--profile=b"],
        ] {
            assert!(
                crate::harnesses::claude::dispatch(&BINDING, &args(raw)).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
