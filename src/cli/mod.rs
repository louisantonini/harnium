mod execute;
mod completions;
mod diagnostics;
mod help;
pub(crate) mod terminal;

use crate::{
    core::{Interface, Result},
    harnesses::{Harness, HARNESSES},
};

enum TraceTarget<'a> {
    None,
    Stderr,
    File(&'a str),
}

impl TraceTarget<'_> {
    fn open(self) -> Result<Option<Box<dyn std::io::Write>>> {
        match self {
            Self::None => Ok(None),
            Self::Stderr => Ok(Some(Box::new(std::io::stderr()))),
            Self::File(path) => Ok(Some(Box::new(
                std::fs::OpenOptions::new().append(true).open(path)?,
            ))),
        }
    }
}

fn is_help_flag(arg: &str) -> bool {
    matches!(arg, "--help" | "-h")
}

fn is_version_flag(arg: &str) -> bool {
    matches!(arg, "--version" | "-V")
}

fn installations(args: &[String]) -> Result<()> {
    use crate::harnesses::installations::discover;
    const USAGE: &str = "Usage: harnctl installations";
    if matches!(args, [flag] if is_help_flag(flag)) {
        println!("{USAGE}\n\nList CLI candidates in PATH order as JSON without running them.");
        return Ok(());
    }
    if args.is_empty() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        println!("{}", serde_json::to_string_pretty(&discover(&path, None))?);
        return Ok(());
    }
    Err(USAGE.into())
}

pub fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (harness, rest) = match args.as_slice() {
        [] => return help::root_help(),
        [flag, ..] if is_help_flag(flag) => return help::root_help(),
        [flag, ..] if is_version_flag(flag) => return help::version(),
        [name, rest @ ..] if name == "installations" => return installations(rest),
        [name, rest @ ..] if name == "completions" => {
            if rest.first().is_some_and(|arg| is_help_flag(arg)) {
                return help::completions_help();
            }
            return completions::run(rest);
        }
        [name, rest @ ..] => {
            let harness = HARNESSES
                .iter()
                .find(|h| h.name == name)
                .ok_or_else(|| diagnostics::unknown_root_arg(name))?;
            (harness, rest)
        }
    };

    let (trace_target, rest) = match rest.first().map(String::as_str) {
        Some("--trace") => (TraceTarget::Stderr, &rest[1..]),
        Some(arg) if arg.starts_with("--trace=") => (TraceTarget::File(&arg[8..]), &rest[1..]),
        _ => (TraceTarget::None, rest),
    };

    if rest.is_empty() || is_help_flag(&rest[0]) {
        return help::harness_help(harness, &[]);
    }
    if rest[0].starts_with('-') {
        return Err(diagnostics::unknown_harness_flag(harness, &rest[0]).into());
    }

    let Some((interface, op, spec)) = harness
        .interfaces
        .iter()
        .find(|i| i.accepts(&rest[0]))
        .into_iter()
        .flat_map(|interface| interface.bindings().map(move |op| (interface, op)))
        .filter_map(|(i, op)| Some((i, op, op.contract?)))
        .filter(|(_, _, spec)| {
            rest.iter()
                .map(String::as_str)
                .take(spec.path.split_whitespace().count())
                .eq(spec.path.split_whitespace())
        })
        .max_by_key(|(_, _, spec)| spec.path.len())
    else {
        if let [prefix @ .., flag] = rest
            && !prefix.is_empty()
            && is_help_flag(flag)
        {
            let prefix_refs: Vec<&str> = prefix.iter().map(String::as_str).collect();
            return help::harness_help(harness, &prefix_refs);
        }
        let rest_refs: Vec<&str> = rest.iter().map(String::as_str).collect();
        let commands = help::all_commands(harness);
        let children = help::child_names_at(&commands, &rest_refs);
        if !children.is_empty() {
            return Err(diagnostics::incomplete_group(harness, &rest_refs, &children).into());
        }
        return Err(diagnostics::unknown_command_or_group(harness, &rest_refs, false).into());
    };

    let params = &rest[spec.path.split_whitespace().count()..];
    let parser = help::leaf_command(harness, interface, op, spec);
    let bin_name = format!("harnctl {} {}", harness.name, spec.path);
    let matches = match parser
        .clone()
        .try_get_matches_from(std::iter::once(bin_name.as_str()).chain(params.iter().map(String::as_str)))
    {
        Ok(v) => v,
        Err(e) if e.kind() == clap::error::ErrorKind::DisplayHelp => {
            print!("{e}");
            return Ok(());
        }
        Err(e) => {
            let commands = help::all_commands(harness);
            let path_tokens: Vec<&str> = spec.path.split_whitespace().collect();
            let children = help::child_names_at(&commands, &path_tokens);
            return Err(
                diagnostics::leaf_parse_error(harness, spec.path, &parser, &children, e).into(),
            );
        }
    };

    check_syntax(harness.name, spec.path, params)?;
    let trace = trace_target.open()?;
    execute::run(harness, interface, op, matches.into(), trace)
}

fn check_syntax(name: &str, path: &str, args: &[String]) -> Result<()> {
    if name == "claude" && matches!(path, "cli plugin tag preview" | "cli plugin validate")
        && args.iter().any(|arg| arg == "--")
    {
        return Err("unexpected -- before plugin path".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_plugin_path_separator() {
        for path in ["cli plugin tag preview", "cli plugin validate"] {
            assert!(super::check_syntax("claude", path, &["--".into(), "./plugin".into()]).is_err());
        }
    }

    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn every_callable_binding_has_a_unique_path_or_a_declared_input() {
        for harness in HARNESSES {
            let mut namespaces = std::collections::BTreeSet::new();
            for interface in harness.interfaces {
                assert!(namespaces.insert(interface.name));
                let mut names = std::collections::BTreeSet::new();
                let mut inputs = std::collections::BTreeSet::new();
                let mut commands = BTreeMap::new();
                for binding in interface.bindings() {
                    assert_eq!(
                        binding.namespace(),
                        interface.name,
                        "{} {}",
                        harness.name,
                        binding.name
                    );
                    assert!(names.insert(binding.name));
                    assert!(
                        !binding.name.is_empty() && !binding.name.contains(char::is_whitespace)
                    );
                    assert!(!binding.usage.trim().is_empty());
                    if let Some(contract) = binding.contract {
                        assert!(commands.insert(contract.path, contract).is_none());
                        assert!(binding.parent.is_none());
                        contract.parser().debug_assert();
                    }
                }
                for binding in interface.bindings() {
                    assert!(binding.command().is_some());
                    assert_eq!(binding.parent.is_some(), binding.parameter.is_some());
                    if let Some(parent) = binding.parent {
                        let parser = commands[parent].parser();
                        let name = binding.parameter.unwrap();
                        assert!(inputs.insert((parent, name)));
                        assert!(
                            parser.get_arguments().any(|arg| arg.get_id() == name),
                            "missing {name} on {} {parent}",
                            harness.name
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod catalog;
