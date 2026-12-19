use crate::{
    core::{Output, Result},
    harnesses::claude,
    transports::process,
};
fn help() -> Result<()> {
    println!("harnctl {} [--trace[=PATH]] COMMAND\n", claude::NAME);
    for spec in claude::operations().filter_map(|op| op.contract) {
        println!(
            "  {}",
            spec.parser()
                .render_usage()
                .to_string()
                .trim_start_matches("Usage: ")
        );
    }
    println!("\n{}", claude::HELP);
    Ok(())
}

pub fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let rest = match args.as_slice() {
        [] => return help(),
        [flag] if flag == "--help" => return help(),
        [name, rest @ ..] if name == claude::NAME => rest,
        _ => return Err("unknown harness, see harnctl --help".into()),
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
        return help();
    }
    let (op, spec) = claude::operations()
        .filter_map(|op| Some((op, op.contract?)))
        .filter(|(_, spec)| {
            rest.iter()
                .map(String::as_str)
                .take(spec.path.split_whitespace().count())
                .eq(spec.path.split_whitespace())
        })
        .max_by_key(|(_, spec)| spec.path.len())
        .ok_or("unknown command, see harnctl --help")?;
    let params = &rest[spec.path.split_whitespace().count()..];
    let matches = match spec
        .parser()
        .try_get_matches_from(std::iter::once(spec.path).chain(params.iter().map(String::as_str)))
    {
        Ok(v) => v,
        Err(e) if e.kind() == clap::error::ErrorKind::DisplayHelp => {
            print!("{e}");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    let normalized;
    let params = if let Some((flag, value)) = ["socket", "instance"].into_iter().find_map(|k| {
        matches
            .try_get_one::<String>(k)
            .ok()
            .flatten()
            .map(|v| (k, v))
    }) {
        normalized = [format!("--{flag}"), value.to_owned()];
        &normalized[..]
    } else {
        params
    };
    match claude::execute(op, params, trace)? {
        Output::Json(value) => {
            println!("{}", serde_json::to_string_pretty(&value)?);
            Ok(())
        }
        Output::Exec(command) => process::replace(command),
    }
}
