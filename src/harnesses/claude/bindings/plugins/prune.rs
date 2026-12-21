use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use serde_json::json;

pub(super) const BINDING: Binding = Binding::new(
    "cli.plugin.prune.preview",
    "[--scope user|project|local]  Preview unneeded automatic dependencies",
    "claude plugin prune --help · --dry-run",
    &Implementation::cli(Target::Global(handle)),
)
.bind(Contract::read(
    "cli plugin prune preview",
    || {
        vec![option("scope", "SCOPE")
            .value_parser(["user", "project", "local"])
            .help("Installation scope to preview pruning for (default: user)")]
    },
    Shape::Object(&[("output", Shape::String)]),
));

fn handle(args: &[String]) -> Result<Output> {
    let args = build_args(args)?;
    Ok(Output::Json(json!({
        "output": crate::harnesses::claude::interfaces::native::capture(&args)?,
    })))
}

fn build_args(args: &[String]) -> Result<Vec<&str>> {
    let mut native = vec!["plugin", "prune", "--dry-run"];
    let scope = match args {
        [] => None,
        [flag, scope] if flag == "--scope" => Some(scope.as_str()),
        [arg] => Some(
            arg.strip_prefix("--scope=")
                .ok_or("expected cli plugin prune preview [--scope user|project|local]")?,
        ),
        _ => return Err("expected cli plugin prune preview [--scope user|project|local]".into()),
    };
    if let Some(scope) = scope {
        if !matches!(scope, "user" | "project" | "local") {
            return Err("expected --scope to be one of: user, project, local".into());
        }
        native.extend(["--scope", scope]);
    }
    Ok(native)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn builds_valid_native_args() {
        assert_eq!(build_args(&[]).unwrap(), ["plugin", "prune", "--dry-run"]);
        for scope in ["user", "project", "local"] {
            assert_eq!(
                build_args(&args(&["--scope", scope])).unwrap(),
                ["plugin", "prune", "--dry-run", "--scope", scope]
            );
            let combined = format!("--scope={scope}");
            assert_eq!(
                build_args(&[combined]).unwrap(),
                ["plugin", "prune", "--dry-run", "--scope", scope]
            );
        }
    }

    #[test]
    fn rejects_invalid_args() {
        for raw in [
            &["--yes"][..],
            &["-y"],
            &["--dry-run"],
            &["--scope"],
            &["--scope="],
            &["--scope", ""],
            &["--scope", "managed"],
            &["--scope=global"],
            &["--scope", "user", "--yes"],
            &["--scope=user", "--yes"],
            &["--scope", "user", "extra"],
            &["--help"],
            &["extra"],
        ] {
            assert!(
                crate::harnesses::claude::dispatch(&BINDING, &args(raw)).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
