use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};
use serde_json::json;

pub(super) const OPERATION: Operation = Operation::new(
    "cli.plugin.details",
    "<NAME>  Report plugin components and estimated token cost",
    "claude plugin details --help",
    &[Implementation::native(Target::Global(handle)).tested_on(
        "2.1.332",
        "tests/plugins.py",
        "native CLI",
    )],
)
.bind(Contract::read(
    "cli plugin details",
    || vec![positional("PLUGIN")],
    Shape::Object(&[("output", Shape::String)]),
));

fn handle(args: &[String]) -> Result<Output> {
    let native_args = build_args(args)?;
    Ok(Output::Json(json!({
        "output": crate::harnesses::claude::interfaces::native::capture(&native_args)?,
    })))
}

fn build_args(args: &[String]) -> Result<Vec<&str>> {
    let [name] = args else {
        return Err("expected cli plugin details <NAME>".into());
    };
    if name.trim().is_empty() || name.starts_with('-') {
        return Err("expected a plugin name".into());
    }
    Ok(vec!["plugin", "details", name.as_str()])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn builds_valid_native_args() {
        assert_eq!(
            build_args(&args(&["iris@test"])).unwrap(),
            ["plugin", "details", "iris@test"]
        );
        assert_eq!(
            build_args(&args(&["iris"])).unwrap(),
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
                crate::harnesses::claude::dispatch(&OPERATION, &args(raw)).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
