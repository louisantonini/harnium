use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use serde_json::json;

pub(super) const BINDING: Binding = Binding::new(
    "cli.plugin.tag.preview",
    "[PATH] [--force] [--message MSG] [--remote NAME]  Preview a plugin release tag",
    "claude plugin tag --help · --dry-run",
    &Implementation::cli(Target::Global(handle)),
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

fn handle(args: &[String]) -> Result<Output> {
    let native_args = build_args(args)?;
    Ok(Output::Json(json!({
        "output": crate::harnesses::claude::interfaces::native::capture(&native_args)?,
    })))
}

fn build_args(args: &[String]) -> Result<Vec<&str>> {
    let mut path: Option<&str> = None;
    let mut force = false;
    let mut message: Option<&str> = None;
    let mut remote: Option<&str> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--force" || arg == "-f" {
            if force {
                return Err("duplicate --force option".into());
            }
            force = true;
        } else if arg == "--message" || arg == "-m" {
            if message.is_some() {
                return Err("duplicate --message option".into());
            }
            i += 1;
            let Some(value) = args.get(i).map(String::as_str) else {
                return Err("missing value for --message".into());
            };
            validate_value(value, "--message")?;
            message = Some(value);
        } else if let Some(value) = arg.strip_prefix("--message=") {
            if message.is_some() {
                return Err("duplicate --message option".into());
            }
            validate_value(value, "--message")?;
            message = Some(value);
        } else if arg == "--remote" {
            if remote.is_some() {
                return Err("duplicate --remote option".into());
            }
            i += 1;
            let Some(value) = args.get(i).map(String::as_str) else {
                return Err("missing value for --remote".into());
            };
            validate_value(value, "--remote")?;
            remote = Some(value);
        } else if let Some(value) = arg.strip_prefix("--remote=") {
            if remote.is_some() {
                return Err("duplicate --remote option".into());
            }
            validate_value(value, "--remote")?;
            remote = Some(value);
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

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn builds_valid_native_args() {
        assert_eq!(build_args(&[]).unwrap(), ["plugin", "tag", "--dry-run"]);
        assert_eq!(
            build_args(&args(&["./plugin"])).unwrap(),
            ["plugin", "tag", "--dry-run", "./plugin"]
        );
        assert_eq!(
            build_args(&args(&[
                "-f",
                "-m",
                "Release %s",
                "--remote",
                "upstream",
                "./plugin",
            ]))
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
            build_args(&args(&[
                "./plugin",
                "--force",
                "--message=v%s",
                "--remote=origin",
            ]))
            .unwrap(),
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
        for raw in [
            &[""][..],
            &["--dry-run"],
            &["--push"],
            &["-h"],
            &["--help"],
            &["--unknown"],
            &["--", "./plugin"],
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
                crate::harnesses::claude::dispatch(&BINDING, &args(raw)).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
