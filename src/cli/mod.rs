use crate::{
    core::{Binding, Interface, Output, Result},
    harnesses::{antigravity, claude, codex},
    transports::process,
};

type Execute = fn(
    &Interface,
    &Binding,
    &[String],
    Option<Box<dyn std::io::Write>>,
    Option<&clap::ArgMatches>,
) -> Result<Output>;

struct Adapter {
    name: &'static str,
    summary: &'static str,
    help: &'static str,
    interfaces: &'static [Interface],
    execute: Execute,
}

const ADAPTERS: &[Adapter] = &[
    Adapter {
        name: claude::NAME,
        summary: "Claude Code adapter",
        help: claude::HELP,
        interfaces: claude::INTERFACES,
        execute: claude::execute,
    },
    Adapter {
        name: codex::NAME,
        summary: "Codex CLI adapter",
        help: codex::HELP,
        interfaces: codex::INTERFACES,
        execute: codex::execute,
    },
    Adapter {
        name: antigravity::NAME,
        summary: "Antigravity CLI adapter",
        help: antigravity::HELP,
        interfaces: antigravity::INTERFACES,
        execute: antigravity::execute,
    },
];

fn root_help() -> Result<()> {
    println!("harnctl <HARNESS> [--trace[=PATH]] COMMAND\n");
    println!("Harnesses:");
    for adapter in ADAPTERS {
        println!("  {:12} {}", adapter.name, adapter.summary);
    }
    println!("\nRun `harnctl <HARNESS> --help` for harness commands.");
    Ok(())
}

fn harness_help(adapter: &Adapter, prefix: &[String]) -> Result<()> {
    let mut found = false;
    for op in adapter.interfaces.iter().flat_map(Interface::bindings) {
        let Some(spec) = op.contract else { continue };
        if !spec
            .path
            .split_whitespace()
            .take(prefix.len())
            .eq(prefix.iter().map(String::as_str))
        {
            continue;
        }
        if !found {
            println!("harnctl {} [--trace[=PATH]] COMMAND\n", adapter.name);
            found = true;
        }
        println!(
            "  {:52} {}",
            spec.parser()
                .render_usage()
                .to_string()
                .trim_start_matches("Usage: "),
            op.usage
                .split_once("  ")
                .map_or(op.usage, |(_, description)| description)
        );
    }
    if !found {
        return Err("unknown interface or command".into());
    }
    if !adapter.help.is_empty() {
        println!("\n{}", adapter.help);
    }
    Ok(())
}

pub fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (adapter, rest) = match args.as_slice() {
        [] => return root_help(),
        [flag] if flag == "--help" => return root_help(),
        [name, rest @ ..] => {
            let adapter = ADAPTERS
                .iter()
                .find(|a| a.name == name)
                .ok_or("unknown harness, see harnctl --help")?;
            (adapter, rest)
        }
    };
    let trace: Option<Box<dyn std::io::Write>> = match rest.first().map(String::as_str) {
        Some("--trace") => Some(Box::new(std::io::stderr())),
        Some(arg) if arg.starts_with("--trace=") => Some(Box::new(
            std::fs::OpenOptions::new().append(true).open(&arg[8..])?,
        )),
        _ => None,
    };
    let rest = &rest[usize::from(trace.is_some())..];
    if rest.is_empty() || rest[0] == "--help" {
        return harness_help(adapter, &[]);
    }
    let Some((interface, op, spec)) = adapter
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
            && flag == "--help"
        {
            return harness_help(adapter, prefix);
        }
        return Err(format!("unknown command, see harnctl {} --help", adapter.name).into());
    };
    let params = &rest[spec.path.split_whitespace().count()..];
    let mut parser = spec.parser().about(
        op.usage
            .split_once("  ")
            .map_or(op.usage, |(_, description)| description),
    );
    for control in interface
        .bindings()
        .filter(|item| item.parent == Some(spec.path))
    {
        parser = parser.mut_arg(control.parameter.unwrap(), |arg| arg.help(control.usage));
    }
    let matches = match parser
        .try_get_matches_from(std::iter::once(spec.path).chain(params.iter().map(String::as_str)))
    {
        Ok(v) => v,
        Err(e) if e.kind() == clap::error::ErrorKind::DisplayHelp => {
            print!("{e}");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    match (adapter.execute)(interface, op, params, trace, Some(&matches))? {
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
        for adapter in ADAPTERS {
            let mut namespaces = std::collections::BTreeSet::new();
            for interface in adapter.interfaces {
                assert!(namespaces.insert(interface.name));
                let mut names = std::collections::BTreeSet::new();
                let mut inputs = std::collections::BTreeSet::new();
                let mut commands = BTreeMap::new();
                for binding in interface.bindings() {
                    assert_eq!(
                        binding.namespace(),
                        interface.name,
                        "{} {}",
                        adapter.name,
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
                            adapter.name
                        );
                    }
                }
            }
        }
    }
}
