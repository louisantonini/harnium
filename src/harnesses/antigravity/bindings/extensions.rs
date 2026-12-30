use crate::core::contract::{Contract, Effect, Response, flag, positional};
use crate::core::{Binding, Output, Result, Target};
use std::process::Command;

pub const BINDINGS: &[Binding] = &[
    Binding::new(
        "extensions.plugin.list",
        "List installed plugins as JSON",
        &Target::Call(plugin_list),
    )
    .bind(Contract {
        path: "cli plugin list",
        args: Vec::new,
        effect: Effect::Read,
        response: Response::Native("JSON"),
    }),
    Binding::new(
        "extensions.plugin.validate",
        "Validate a plugin manifest and files or marketplace catalog as JSON",
        &Target::Call(plugin_validate),
    )
    .bind(Contract {
        path: "cli plugin validate",
        args: || {
            vec![
                positional("TARGET").help(
                    "Plugin directory, manifest path, or marketplace target to validate (must not start with '-')",
                ),
                flag("strict").help("Enable strict plugin validation checks (--strict)"),
            ]
        },
        effect: Effect::Read,
        response: Response::Native("JSON and validation exit status"),
    }),
    Binding::new(
        "extensions.agent.list",
        "List available agents",
        &Target::Call(list_agents),
    )
    .bind(Contract {
        path: "cli agent list",
        args: Vec::new,
        effect: Effect::Read,
        response: Response::Native("Antigravity streams and exit status"),
    }),
];

fn plugin_list(_: &crate::core::Inputs) -> Result<Output> {
    Ok(Output::Exec(build_plugin_list_command()))
}

fn plugin_validate(matches: &crate::core::Inputs) -> Result<Output> {
    let target = matches
        .text("TARGET")
        .ok_or("missing TARGET")?;
    let strict = matches.enabled("strict");
    Ok(Output::Exec(build_plugin_validate_command(target, strict)?))
}

fn build_plugin_list_args() -> [&'static str; 3] {
    ["plugin", "list", "--json"]
}

fn build_plugin_list_command() -> Command {
    let mut cmd = Command::new("agy");
    cmd.args(build_plugin_list_args());
    cmd
}

fn validate_target(target: &str) -> Result<()> {
    if target.trim().is_empty() || target.starts_with('-') || target.contains('\0') {
        return Err(
            "invalid TARGET: expected a non-empty plugin path or target not starting with '-'"
                .into(),
        );
    }
    Ok(())
}

fn build_plugin_validate_args(target: &str, strict: bool) -> Result<Vec<&str>> {
    validate_target(target)?;
    let mut argv = Vec::with_capacity(5);
    argv.extend(["plugin", "validate", target]);
    if strict {
        argv.push("--strict");
    }
    argv.push("--json");
    Ok(argv)
}

fn build_plugin_validate_command(target: &str, strict: bool) -> Result<Command> {
    let argv = build_plugin_validate_args(target, strict)?;
    let mut cmd = Command::new("agy");
    cmd.args(argv);
    Ok(cmd)
}

pub(crate) fn agent_list_command(args: &[String]) -> Result<Command> {
    if !args.is_empty() {
        return Err("agent list takes no arguments".into());
    }
    let mut cmd = Command::new("agy");
    cmd.arg("agents");
    Ok(cmd)
}

fn list_agents(_: &crate::core::Inputs) -> Result<Output> {
    Ok(Output::Exec(agent_list_command(&[])?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn operation(name: &str) -> &'static Binding {
        BINDINGS
            .iter()
            .find(|op| op.name == name)
            .expect("operation in catalog")
    }

    #[test]
    fn builds_readonly_plugin_list_native_command() {
        assert_eq!(build_plugin_list_args(), ["plugin", "list", "--json"]);
        let cmd = build_plugin_list_command();
        assert_eq!(cmd.get_program(), OsStr::new("agy"));
        let argv: Vec<_> = cmd.get_args().collect();
        assert_eq!(
            argv,
            [
                OsStr::new("plugin"),
                OsStr::new("list"),
                OsStr::new("--json")
            ]
        );
    }

    #[test]
    fn builds_readonly_plugin_validate_native_command() {
        assert_eq!(
            build_plugin_validate_args("./my-plugin", false).unwrap(),
            ["plugin", "validate", "./my-plugin", "--json"]
        );
        assert_eq!(
            build_plugin_validate_args("./my-plugin", true).unwrap(),
            ["plugin", "validate", "./my-plugin", "--strict", "--json"]
        );
        assert_eq!(
            build_plugin_validate_args("catalog@market", true).unwrap(),
            ["plugin", "validate", "catalog@market", "--strict", "--json"]
        );

        let cmd = build_plugin_validate_command("./demo", true).unwrap();
        assert_eq!(cmd.get_program(), OsStr::new("agy"));
        let argv: Vec<_> = cmd.get_args().collect();
        assert_eq!(
            argv,
            [
                OsStr::new("plugin"),
                OsStr::new("validate"),
                OsStr::new("./demo"),
                OsStr::new("--strict"),
                OsStr::new("--json"),
            ]
        );
    }

    #[test]
    fn rejects_invalid_validate_targets() {
        for bad in ["", "   ", "\t", "-", "-s", "--strict", "--json", "a\0b"] {
            assert!(
                build_plugin_validate_args(bad, false).is_err(),
                "expected target {bad:?} to be rejected"
            );
            assert!(
                build_plugin_validate_command(bad, true).is_err(),
                "expected strict target {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn contracts_enforce_typed_flags_and_readonly_handoff() {
        let list_spec = operation("extensions.plugin.list")
            .contract
            .expect("plugin list contract");
        list_spec.parser().debug_assert();
        assert!(matches!(list_spec.effect, Effect::Read));
        assert!(matches!(list_spec.response, Response::Native(_)));
        assert!(
            list_spec
                .parser()
                .try_get_matches_from(["cli plugin list"])
                .is_ok()
        );
        for bad in [
            &["cli plugin list", "--json"][..],
            &["cli plugin list", "--strict"],
            &["cli plugin list", "extra"],
        ] {
            assert!(
                list_spec.parser().try_get_matches_from(bad).is_err(),
                "expected list args {bad:?} to fail"
            );
        }

        let validate_spec = operation("extensions.plugin.validate")
            .contract
            .expect("plugin validate contract");
        validate_spec.parser().debug_assert();
        assert!(matches!(validate_spec.effect, Effect::Read));
        assert!(matches!(validate_spec.response, Response::Native(_)));

        let m1 = validate_spec
            .parser()
            .try_get_matches_from(["cli plugin validate", "./plugin"]).map(crate::core::Inputs::from)
            .unwrap();
        assert_eq!(
            m1.text("TARGET").map(String::as_str),
            Some("./plugin")
        );
        assert!(!m1.enabled("strict"));

        let m2 = validate_spec
            .parser()
            .try_get_matches_from(["cli plugin validate", "--strict", "./plugin"]).map(crate::core::Inputs::from)
            .unwrap();
        assert_eq!(
            m2.text("TARGET").map(String::as_str),
            Some("./plugin")
        );
        assert!(m2.enabled("strict"));

        let m3 = validate_spec
            .parser()
            .try_get_matches_from(["cli plugin validate", "./plugin", "--strict"]).map(crate::core::Inputs::from)
            .unwrap();
        assert_eq!(
            m3.text("TARGET").map(String::as_str),
            Some("./plugin")
        );
        assert!(m3.enabled("strict"));

        for bad in [
            &["cli plugin validate"][..],
            &["cli plugin validate", "--strict"],
            &["cli plugin validate", "./a", "./b"],
            &["cli plugin validate", "./a", "--json"],
            &["cli plugin validate", "./a", "--unknown"],
            &["cli plugin validate", "./a", "--strict", "--strict"],
        ] {
            assert!(
                validate_spec.parser().try_get_matches_from(bad).is_err(),
                "expected validate args {bad:?} to fail"
            );
        }
    }

    #[test]
    fn readonly_extension_operations_are_implemented_with_contracts() {
        assert_eq!(BINDINGS.len(), 3);
        for op in BINDINGS {
            assert!(op.contract.is_some(), "contract {}", op.name);
        }
    }

    #[test]
    fn builds_exact_agy_agents_command_with_no_extra_args() {
        let cmd = agent_list_command(&[]).expect("agent list command");
        assert_eq!(cmd.get_program(), OsStr::new("agy"));
        let argv: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(argv, vec![OsStr::new("agents")]);
    }

    #[test]
    fn rejects_unexpected_arguments() {
        for bad in [
            vec!["--json".to_owned()],
            vec!["--all".to_owned()],
            vec!["extra".to_owned()],
            vec!["--".to_owned()],
            vec!["".to_owned()],
        ] {
            let err = agent_list_command(&bad).expect_err("expected error");
            assert!(err.to_string().contains("no arguments"), "got: {err}");
        }
    }

    #[test]
    fn operation_contract_is_readonly_native_handoff() {
        let op = BINDINGS
            .iter()
            .find(|op| op.name == "extensions.agent.list")
            .expect("extensions.agent.list operation");

        let spec = op.contract.expect("contract");
        assert_eq!(spec.path, "cli agent list");
        assert!(matches!(spec.effect, Effect::Read));
        assert!(matches!(spec.response, Response::Native(_)));
        assert!((spec.args)().is_empty());
        spec.parser().debug_assert();
    }
}
