use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};

pub(super) const BINDING: Binding = Binding::new(
    "plugin.list",
    "[--data-size [PLUGIN]]  List installed plugins as JSON",
    &Target::Call(list),
)
.bind(Contract::read(
    "cli plugin list",
    || {
        vec![option("data-size", "PLUGIN")
            .num_args(0..=1)
            .help("Measure saved data directory size for all installed plugins, or only PLUGIN")]
    },
    Shape::Any,
));

fn list(matches: &crate::core::Inputs) -> Result<Output> {
    let native = build_native_args(matches)?;
    crate::harnesses::claude::interfaces::native::json(&native)
}

fn build_native_args(inputs: &crate::core::Inputs) -> Result<Vec<&str>> {
    let mut native = vec!["plugin", "list", "--json"];
    match inputs.text("data-size").map(String::as_str) {
        None if inputs.contains("data-size") => native.push("--data-size"),
        None => {}
        Some(plugin) => {
            validate_plugin(plugin)?;
            native.extend(["--data-size", plugin]);
        }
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

    fn parse_and_build(raw: &[&str]) -> Result<Vec<String>> {
        let inputs = BINDING
            .contract
            .unwrap()
            .parser()
            .no_binary_name(true)
            .try_get_matches_from(raw)
            .map(crate::core::Inputs::from)
            .map_err(|err| err.to_string())?;
        build_native_args(&inputs).map(|v| v.into_iter().map(str::to_owned).collect())
    }

    #[test]
    fn builds_valid_native_arguments() {
        assert_eq!(parse_and_build(&[]).unwrap(), ["plugin", "list", "--json"]);
        assert_eq!(
            parse_and_build(&["--data-size"]).unwrap(),
            ["plugin", "list", "--json", "--data-size"]
        );
        assert_eq!(
            parse_and_build(&["--data-size", "demo@market"]).unwrap(),
            ["plugin", "list", "--json", "--data-size", "demo@market"]
        );
        assert_eq!(
            parse_and_build(&["--data-size=demo@market"]).unwrap(),
            ["plugin", "list", "--json", "--data-size", "demo@market"]
        );
    }

    #[test]
    fn rejects_invalid_arguments_before_provider() {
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
            assert!(
                parse_and_build(raw).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
