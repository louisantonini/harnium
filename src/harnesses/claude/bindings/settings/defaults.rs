use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};

pub(super) const BINDING: Binding = Binding::new(
    "auto-mode.defaults",
    "[--label PREFIX]  Print default auto mode rules as JSON",
    &Target::Call(handle),
)
.bind(Contract::read(
    "cli auto-mode defaults",
    || {
        vec![option("label", "PREFIX")
            .help("Filter to rules whose label starts with this non-empty prefix (case-insensitive)")]
    },
    Shape::Any,
));

fn handle(matches: &crate::core::Inputs) -> Result<Output> {
    let label = matches.text("label").map(String::as_str);
    crate::harnesses::claude::interfaces::native::json(&command_args_from_label(label)?)
}

fn command_args_from_label(label: Option<&str>) -> Result<Vec<&str>> {
    match label {
        None => Ok(vec!["auto-mode", "defaults"]),
        Some("") => Err("--label requires a non-empty value".into()),
        Some(prefix) => Ok(vec!["auto-mode", "defaults", "--label", prefix]),
    }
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
        let label = inputs.text("label").map(String::as_str);
        command_args_from_label(label).map(|v| v.into_iter().map(str::to_owned).collect())
    }

    #[test]
    fn builds_valid_command_args() {
        assert_eq!(parse_and_build(&[]).unwrap(), ["auto-mode", "defaults"]);
        assert_eq!(
            parse_and_build(&["--label", "p:"]).unwrap(),
            ["auto-mode", "defaults", "--label", "p:"]
        );
        assert_eq!(
            parse_and_build(&["--label=p:"]).unwrap(),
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
            assert!(parse_and_build(bad).is_err(), "{bad:?}");
        }
    }
}
