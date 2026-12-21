use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};

pub(super) const BINDING: Binding = Binding::new(
    "cli.plugin.configure",
    "<PLUGIN>  Inspect plugin options and unset values",
    "claude plugin configure --help",
    &Implementation::cli(Target::Global(handle)),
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

fn handle(args: &[String]) -> Result<Output> {
    let id = parse_plugin_id(args)?;
    crate::harnesses::claude::interfaces::native::json(&["plugin", "configure", "--json", id])
}

fn parse_plugin_id(args: &[String]) -> Result<&str> {
    let [id] = args else {
        return Err("expected cli plugin configure <PLUGIN>".into());
    };
    if id.trim().is_empty() || id.starts_with('-') {
        return Err("expected a plugin id".into());
    }
    Ok(id.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn accepts_single_plugin_id() {
        assert_eq!(parse_plugin_id(&args(&["iris@test"])).unwrap(), "iris@test");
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
                crate::harnesses::claude::dispatch(&BINDING, &args(raw)).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
