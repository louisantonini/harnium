mod completions;
mod diagnostics;
mod help;

use crate::{
    core::{Binding, Interface, Output, Result, process},
    harnesses::{antigravity, claude, codex},
};

pub(super) type Execute = fn(
    &Interface,
    &Binding,
    &[String],
    Option<Box<dyn std::io::Write>>,
    Option<&clap::ArgMatches>,
) -> Result<Output>;

pub(super) struct Harness {
    pub(super) name: &'static str,
    pub(super) summary: &'static str,
    pub(super) help: &'static str,
    pub(super) interfaces: &'static [Interface],
    pub(super) execute: Execute,
}

pub(super) const HARNESSES: &[Harness] = &[
    Harness {
        name: claude::NAME,
        summary: "Claude Code harness",
        help: claude::HELP,
        interfaces: claude::INTERFACES,
        execute: claude::execute,
    },
    Harness {
        name: codex::NAME,
        summary: "Codex CLI harness",
        help: codex::HELP,
        interfaces: codex::INTERFACES,
        execute: codex::execute,
    },
    Harness {
        name: antigravity::NAME,
        summary: "Antigravity CLI harness",
        help: antigravity::HELP,
        interfaces: antigravity::INTERFACES,
        execute: antigravity::execute,
    },
];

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

pub fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (harness, rest) = match args.as_slice() {
        [] => return help::root_help(),
        [flag, ..] if is_help_flag(flag) => return help::root_help(),
        [flag, ..] if is_version_flag(flag) => return help::version(),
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

    let trace = trace_target.open()?;
    match (harness.execute)(interface, op, params, trace, Some(&matches))? {
        Output::Json(value) => {
            println!("{}", serde_json::to_string_pretty(&value)?);
            Ok(())
        }
        Output::Streamed => Ok(()),
        Output::Exec(command) => process::replace(command),
    }
}

#[cfg(test)]
mod tests {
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
                    assert!(!binding.source.trim().is_empty() && !binding.usage.trim().is_empty());
                    assert!(!binding.implementation.id.is_empty());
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

    #[test]
    fn every_declared_derived_binding_is_implemented() {
        let mut implemented = std::collections::BTreeSet::new();
        for harness in HARNESSES {
            for interface in harness.interfaces {
                for binding in interface.bindings() {
                    implemented.insert((harness.name, interface.name, binding.name));
                }
            }
        }
        for &(harness, interface, id) in crate::core::discovery::DERIVED_BINDINGS {
            assert!(
                implemented.contains(&(harness, interface, id)),
                "derived binding ({harness}, {interface}, {id}) is not implemented"
            );
        }
    }
}
