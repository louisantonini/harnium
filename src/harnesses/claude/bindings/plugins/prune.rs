use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};
use serde_json::json;

pub(super) const BINDING: Binding = Binding::new(
    "plugin.prune.preview",
    "[--scope user|project|local]  Preview unneeded automatic dependencies",
    &Target::Call(handle),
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

fn handle(matches: &crate::core::Inputs) -> Result<Output> {
    let scope = matches.text("scope").map(String::as_str);
    let args = build_args_from_scope(scope)?;
    Ok(Output::Json(json!({
        "output": crate::harnesses::claude::interfaces::native::capture(&args)?,
    })))
}

fn build_args_from_scope(scope: Option<&str>) -> Result<Vec<&str>> {
    let mut native = vec!["plugin", "prune", "--dry-run"];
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

    fn parse_and_build(raw: &[&str]) -> Result<Vec<String>> {
        let inputs = BINDING
            .contract
            .unwrap()
            .parser()
            .no_binary_name(true)
            .try_get_matches_from(raw)
            .map(crate::core::Inputs::from)
            .map_err(|err| err.to_string())?;
        let scope = inputs.text("scope").map(String::as_str);
        build_args_from_scope(scope).map(|v| v.into_iter().map(str::to_owned).collect())
    }

    #[test]
    fn builds_valid_native_args() {
        assert_eq!(
            parse_and_build(&[]).unwrap(),
            ["plugin", "prune", "--dry-run"]
        );
        for scope in ["user", "project", "local"] {
            assert_eq!(
                parse_and_build(&["--scope", scope]).unwrap(),
                ["plugin", "prune", "--dry-run", "--scope", scope]
            );
            let combined = format!("--scope={scope}");
            assert_eq!(
                parse_and_build(&[combined.as_str()]).unwrap(),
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
                parse_and_build(raw).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
