use crate::{
    core::{Operation, Output, Result},
    harnesses::{antigravity, claude, codex},
    transports::process,
};

type Execute = fn(
    &Operation,
    &[String],
    Option<Box<dyn std::io::Write>>,
    Option<&clap::ArgMatches>,
) -> Result<Output>;

struct Adapter {
    name: &'static str,
    summary: &'static str,
    help: &'static str,
    operations: fn() -> Box<dyn Iterator<Item = &'static Operation>>,
    execute: Execute,
}

const ADAPTERS: &[Adapter] = &[
    Adapter {
        name: claude::NAME,
        summary: "Claude Code adapter",
        help: claude::HELP,
        operations: || Box::new(claude::operations()),
        execute: claude::execute,
    },
    Adapter {
        name: codex::NAME,
        summary: "Codex CLI adapter",
        help: codex::HELP,
        operations: || Box::new(codex::operations()),
        execute: codex::execute,
    },
    Adapter {
        name: antigravity::NAME,
        summary: "Antigravity CLI adapter",
        help: antigravity::HELP,
        operations: || Box::new(antigravity::operations()),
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
    println!("harnctl {} [--trace[=PATH]] COMMAND\n", adapter.name);
    let mut found = false;
    for op in (adapter.operations)() {
        let Some(spec) = op.contract else { continue };
        if !spec
            .path
            .split_whitespace()
            .take(prefix.len())
            .eq(prefix.iter().map(String::as_str))
        {
            continue;
        }
        found = true;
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
    if let [prefix @ .., flag] = rest
        && flag == "--help"
        && !(adapter.operations)()
            .filter_map(|op| op.contract)
            .any(|spec| {
                spec.path
                    .split_whitespace()
                    .eq(prefix.iter().map(String::as_str))
            })
    {
        return harness_help(adapter, prefix);
    }
    let (op, spec) = (adapter.operations)()
        .filter_map(|op| Some((op, op.contract?)))
        .filter(|(_, spec)| {
            rest.iter()
                .map(String::as_str)
                .take(spec.path.split_whitespace().count())
                .eq(spec.path.split_whitespace())
        })
        .max_by_key(|(_, spec)| spec.path.len())
        .ok_or_else(|| format!("unknown command, see harnctl {} --help", adapter.name))?;
    let params = &rest[spec.path.split_whitespace().count()..];
    let mut parser = spec.parser().about(
        op.usage
            .split_once("  ")
            .map_or(op.usage, |(_, description)| description),
    );
    for control in (adapter.operations)().filter(|item| item.parent == Some(spec.path)) {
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
    match (adapter.execute)(op, params, trace, Some(&matches))? {
        Output::Json(value) => {
            println!("{}", serde_json::to_string_pretty(&value)?);
            Ok(())
        }
        Output::Streamed => Ok(()),
        Output::Exec(command) => process::replace(command),
    }
}
