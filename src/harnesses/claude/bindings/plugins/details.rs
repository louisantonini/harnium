use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};
use serde_json::json;

pub(super) const BINDING: Binding = Binding::new(
    "plugin.details",
    "<NAME>  Report plugin components and estimated token cost",
    &Target::Call(handle),
)
.bind(Contract::read(
    "cli plugin details",
    || {
        vec![positional("PLUGIN")
            .help("Plugin name or name@marketplace identifier (from `cli plugin list`)")]
    },
    Shape::Object(&[("output", Shape::String)]),
));

fn handle(matches: &crate::core::Inputs) -> Result<Output> {
    let name = matches
        .text("PLUGIN")
        .map(String::as_str)
        .ok_or("expected cli plugin details <NAME>")?;
    let native_args = build_args_from_name(name)?;
    Ok(Output::Json(json!({
        "output": crate::harnesses::claude::interfaces::native::capture(&native_args)?,
    })))
}

fn build_args_from_name(name: &str) -> Result<Vec<&str>> {
    if name.trim().is_empty() || name.starts_with('-') {
        return Err("expected a plugin name".into());
    }
    Ok(vec!["plugin", "details", name])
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
        let name = inputs
            .text("PLUGIN")
            .map(String::as_str)
            .ok_or("expected cli plugin details <NAME>")?;
        build_args_from_name(name).map(|v| v.into_iter().map(str::to_owned).collect())
    }

    #[test]
    fn builds_valid_native_args() {
        assert_eq!(
            parse_and_build(&["iris@test"]).unwrap(),
            ["plugin", "details", "iris@test"]
        );
        assert_eq!(
            parse_and_build(&["iris"]).unwrap(),
            ["plugin", "details", "iris"]
        );
    }

    #[test]
    fn rejects_invalid_args() {
        for raw in [
            &[][..],
            &[""],
            &["   "],
            &["-"],
            &["-h"],
            &["--help"],
            &["--json"],
            &["--plugin-dir", "./plugin"],
            &["iris@test", "extra"],
            &["iris@test", "--json"],
        ] {
            assert!(
                parse_and_build(raw).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
