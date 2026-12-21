use crate::core::contract::*;
use crate::core::{Binding, Implementation, Result, Target};

pub(super) const BINDING: Binding = Binding::new(
    "cli.auto-mode.defaults",
    "[--label PREFIX]  Print default auto mode rules as JSON",
    "claude auto-mode defaults --help",
    &Implementation::cli(Target::Global(|args| {
        crate::harnesses::claude::interfaces::native::json(&command_args(args)?)
    })),
)
.bind(Contract::read(
    "cli auto-mode defaults",
    || {
        vec![option("label", "PREFIX")
            .help("Filter to rules whose label starts with this non-empty prefix (case-insensitive)")]
    },
    Shape::Any,
));

fn command_args(args: &[String]) -> Result<Vec<&str>> {
    let label = match args {
        [] => None,
        [flag, prefix] if flag == "--label" => Some(prefix.as_str()),
        [arg] => Some(
            arg.strip_prefix("--label=")
                .ok_or("expected [--label PREFIX]")?,
        ),
        _ => return Err("expected [--label PREFIX]".into()),
    };
    match label {
        None => Ok(vec!["auto-mode", "defaults"]),
        Some("") => Err("--label requires a non-empty value".into()),
        Some(prefix) => Ok(vec!["auto-mode", "defaults", "--label", prefix]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn builds_valid_command_args() {
        assert_eq!(command_args(&[]).unwrap(), ["auto-mode", "defaults"]);
        assert_eq!(
            command_args(&args(&["--label", "p:"])).unwrap(),
            ["auto-mode", "defaults", "--label", "p:"]
        );
        assert_eq!(
            command_args(&args(&["--label=p:"])).unwrap(),
            ["auto-mode", "defaults", "--label", "p:"]
        );
    }

    #[test]
    fn rejects_invalid_args() {
        for bad in [
            &["--label"][..],
            &["--label", ""][..],
            &["--label="][..],
            &["--unknown"][..],
            &["extra"][..],
            &["--label", "a", "b"][..],
            &["--label=a", "--label=b"][..],
        ] {
            assert!(command_args(&args(bad)).is_err(), "{bad:?}");
        }
    }
}
