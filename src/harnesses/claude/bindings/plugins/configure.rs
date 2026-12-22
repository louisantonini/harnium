use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};

pub(super) const BINDING: Binding = Binding::new(
    "plugin.configure",
    "<PLUGIN>  Inspect plugin options and unset values",
    &Target::Call(handle),
)
.bind(Contract::read(
    "cli plugin configure",
    || {
        vec![positional("PLUGIN").help(
            "Installed plugin identifier (name or name@marketplace; from `cli plugin list`)",
        )]
    },
    Shape::Object(&[]),
));

fn handle(matches: &crate::core::Inputs) -> Result<Output> {
    let id = matches
        .text("PLUGIN")
        .map(String::as_str)
        .ok_or("expected cli plugin configure <PLUGIN>")?;
    validate_plugin_id(id)?;
    crate::harnesses::claude::interfaces::native::json(&["plugin", "configure", "--json", id])
}

fn validate_plugin_id(id: &str) -> Result<&str> {
    if id.trim().is_empty() || id.starts_with('-') {
        return Err("expected a plugin id".into());
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_plugin_id(raw: &[&str]) -> Result<String> {
        let inputs = BINDING
            .contract
            .unwrap()
            .parser()
            .no_binary_name(true)
            .try_get_matches_from(raw)
            .map(crate::core::Inputs::from)
            .map_err(|err| err.to_string())?;
        let id = inputs
            .text("PLUGIN")
            .map(String::as_str)
            .ok_or("expected cli plugin configure <PLUGIN>")?;
        validate_plugin_id(id).map(str::to_owned)
    }

    #[test]
    fn accepts_single_plugin_id() {
        assert_eq!(parse_plugin_id(&["iris@test"]).unwrap(), "iris@test");
    }

    #[test]
    fn rejects_invalid_args() {
        for raw in [
            &[][..],
            &[""],
            &["   "],
            &["-"],
            &["-h"],
            &["--json"],
            &["--help"],
            &["--values-stdin"],
            &["iris@test", "extra"],
            &["iris@test", "--values-stdin"],
        ] {
            assert!(
                parse_plugin_id(raw).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
