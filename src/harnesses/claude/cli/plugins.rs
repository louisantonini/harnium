use crate::core::{Operation, Output, Result};

pub(super) const OPERATION: Operation = Operation::new(
    "cli.plugin.list",
    "[--data-size [PLUGIN]]  List installed plugins as JSON",
    "claude plugin list --help",
    list,
);

fn list(args: &[String]) -> Result<Output> {
    let native_args = build_args(args)?;
    super::native_json(&native_args)
}

fn build_args(args: &[String]) -> Result<Vec<&str>> {
    let mut native = vec!["plugin", "list", "--json"];
    match args {
        [] => {}
        [flag] if flag == "--data-size" => native.push("--data-size"),
        [flag, plugin] if flag == "--data-size" => {
            validate_plugin(plugin)?;
            native.extend(["--data-size", plugin.as_str()]);
        }
        [flag] => {
            let Some(plugin) = flag.strip_prefix("--data-size=") else {
                return Err("expected cli.plugin.list [--data-size [PLUGIN]]".into());
            };
            validate_plugin(plugin)?;
            native.extend(["--data-size", plugin]);
        }
        _ => return Err("expected cli.plugin.list [--data-size [PLUGIN]]".into()),
    }
    Ok(native)
}

fn validate_plugin(plugin: &str) -> Result<()> {
    if plugin.is_empty() || plugin.starts_with('-') {
        return Err("expected a plugin name for --data-size".into());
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
            build_args(&args(&[])).unwrap(),
            ["plugin", "list", "--json"]
        );
        assert_eq!(
            build_args(&args(&["--data-size"])).unwrap(),
            ["plugin", "list", "--json", "--data-size"]
        );
        assert_eq!(
            build_args(&args(&["--data-size", "demo@market"])).unwrap(),
            ["plugin", "list", "--json", "--data-size", "demo@market"]
        );
        assert_eq!(
            build_args(&args(&["--data-size=demo@market"])).unwrap(),
            ["plugin", "list", "--json", "--data-size", "demo@market"]
        );
    }

    #[test]
    fn rejects_invalid_arguments_before_provider() {
        let handler = OPERATION.handler.unwrap();
        for raw in [
            &["--available"][..],
            &["--json"],
            &["--unknown"],
            &["demo"],
            &["--data-size="],
            &["--data-size", ""],
            &["--data-size", "--available"],
            &["--data-size=-x"],
            &["--data-size", "--data-size"],
            &["--data-size", "a", "b"],
            &["--data-size=a", "b"],
        ] {
            assert!(handler(&args(raw)).is_err(), "expected error for {raw:?}");
        }
    }
}
