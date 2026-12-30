use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};
use serde_json::json;

pub(super) const BINDING: Binding = Binding::new(
    "plugin.tag.preview",
    "[PATH] [--force] [--message MSG] [--remote NAME]  Preview a plugin release tag",
    &Target::Call(handle),
)
.bind(Contract::read(
    "cli plugin tag preview",
    || {
        vec![
            positional("PATH")
                .required(false)
                .help("Plugin directory path to preview release tag for (defaults to current directory)"),
            flag("force")
                .short('f')
                .help("Preview ignoring dirty-working-tree and tag-already-exists checks"),
            option("message", "MSG")
                .short('m')
                .help("Tag annotation message (%s expands to version)"),
            option("remote", "REMOTE")
                .help("Git remote name to target in the preview (default: origin)"),
        ]
    },
    Shape::Object(&[("output", Shape::String)]),
));

fn handle(matches: &crate::core::Inputs) -> Result<Output> {
    let path = matches.text("PATH").map(String::as_str);
    let force = matches.enabled("force");
    let message = matches.text("message").map(String::as_str);
    let remote = matches.text("remote").map(String::as_str);
    let native_args = build_args_from_parts(path, force, message, remote)?;
    Ok(Output::Json(json!({
        "output": crate::harnesses::claude::interfaces::native::capture(&native_args)?,
    })))
}

fn build_args_from_parts<'a>(
    path: Option<&'a str>,
    force: bool,
    message: Option<&'a str>,
    remote: Option<&'a str>,
) -> Result<Vec<&'a str>> {
    if let Some(msg) = message {
        validate_value(msg, "--message")?;
    }
    if let Some(name) = remote {
        validate_value(name, "--remote")?;
    }
    if path.is_some_and(|dir| dir.is_empty() || dir.starts_with('-')) {
        return Err("expected a non-empty plugin path, starting with a directory or file name".into());
    }
    let mut native = vec!["plugin", "tag", "--dry-run"];
    if force {
        native.push("--force");
    }
    if let Some(msg) = message {
        native.extend(["--message", msg]);
    }
    if let Some(name) = remote {
        native.extend(["--remote", name]);
    }
    if let Some(dir) = path {
        native.push(dir);
    }
    Ok(native)
}

fn validate_value(value: &str, flag: &str) -> Result<()> {
    if value.trim().is_empty() || value.starts_with('-') {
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
        let path = inputs.text("PATH").map(String::as_str);
        let force = inputs.enabled("force");
        let message = inputs.text("message").map(String::as_str);
        let remote = inputs.text("remote").map(String::as_str);
        build_args_from_parts(path, force, message, remote)
            .map(|v| v.into_iter().map(str::to_owned).collect())
    }

    #[test]
    fn builds_valid_native_args() {
        assert_eq!(
            parse_and_build(&[]).unwrap(),
            ["plugin", "tag", "--dry-run"]
        );
        assert_eq!(
            parse_and_build(&["./plugin"]).unwrap(),
            ["plugin", "tag", "--dry-run", "./plugin"]
        );
        assert_eq!(
            parse_and_build(&["-f", "-m", "Release %s", "--remote", "upstream", "./plugin"])
                .unwrap(),
            [
                "plugin",
                "tag",
                "--dry-run",
                "--force",
                "--message",
                "Release %s",
                "--remote",
                "upstream",
                "./plugin",
            ]
        );
        assert_eq!(
            parse_and_build(&["./plugin", "--force", "--message=v%s", "--remote=origin"]).unwrap(),
            [
                "plugin",
                "tag",
                "--dry-run",
                "--force",
                "--message",
                "v%s",
                "--remote",
                "origin",
                "./plugin",
            ]
        );
    }

    #[test]
    fn rejects_invalid_args() {
        assert!(build_args_from_parts(Some("--push"), false, None, None).is_err());
        for raw in [
            &[""][..],
            &["--dry-run"],
            &["--push"],
            &["-h"],
            &["--help"],
            &["--unknown"],
            &["./a", "./b"],
            &["--force", "-f"],
            &["--message"],
            &["-m"],
            &["--message="],
            &["--message", ""],
            &["--message", "   "],
            &["--message", "--force"],
            &["--message=-x"],
            &["--message", "a", "-m", "b"],
            &["--remote"],
            &["--remote="],
            &["--remote", ""],
            &["--remote", "--force"],
            &["--remote=-x"],
            &["--remote", "a", "--remote=b"],
            &["./plugin", "--push"],
        ] {
            assert!(
                parse_and_build(raw).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
