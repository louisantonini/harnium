use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};
use std::process::Command;

pub(super) const BINDING: Binding = Binding::new(
    "plugin.validate",
    "PATH [--strict] [--profile NAME]  Validate manifests or a directory of plugin components as JSON",
    &Target::Call(handle),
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

fn handle(matches: &crate::core::Inputs) -> Result<Output> {
    let path = matches
        .text("PATH")
        .map(String::as_str)
        .ok_or("expected cli plugin validate PATH [--strict] [--profile NAME]")?;
    let strict = matches.enabled("strict");
    let profile = matches.text("profile").map(String::as_str);
    let native_args = build_args_from_parts(path, strict, profile)?;
    let mut cmd = Command::new("claude");
    cmd.args(native_args);
    Ok(Output::Exec(cmd))
}

fn build_args_from_parts<'a>(
    path: &'a str,
    strict: bool,
    profile: Option<&'a str>,
) -> Result<Vec<&'a str>> {
    if path.is_empty() || path.starts_with('-') {
        return Err("expected a non-empty PATH".into());
    }
    if let Some(name) = profile {
        validate_value(name, "--profile")?;
    }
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

    fn parse_and_build(raw: &[&str]) -> Result<Vec<String>> {
        let inputs = BINDING
            .contract
            .unwrap()
            .parser()
            .no_binary_name(true)
            .try_get_matches_from(raw)
            .map(crate::core::Inputs::from)
            .map_err(|err| err.to_string())?;
        let path = inputs
            .text("PATH")
            .map(String::as_str)
            .ok_or("expected cli plugin validate PATH [--strict] [--profile NAME]")?;
        let strict = inputs.enabled("strict");
        let profile = inputs.text("profile").map(String::as_str);
        build_args_from_parts(path, strict, profile)
            .map(|v| v.into_iter().map(str::to_owned).collect())
    }

    #[test]
    fn builds_valid_native_arguments() {
        assert_eq!(
            parse_and_build(&["./plugin"]).unwrap(),
            ["plugin", "validate", "--json", "./plugin"]
        );
        assert_eq!(
            parse_and_build(&["./plugin", "--strict"]).unwrap(),
            ["plugin", "validate", "--json", "./plugin", "--strict"]
        );
        assert_eq!(
            parse_and_build(&["./plugin", "--profile", "prod"]).unwrap(),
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
            parse_and_build(&["--strict", "--profile=prod", "./plugin"]).unwrap(),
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
        assert!(build_args_from_parts("--strict", false, None).is_err());
        for raw in [
            &[][..],
            &[""],
            &["--strict"],
            &["-p"],
            &["--json"],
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
                parse_and_build(raw).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
