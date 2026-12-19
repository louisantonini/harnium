use crate::{
    core::{Output, Result},
    harnesses::claude,
    transports::process,
};

fn help() -> Result<()> {
    println!("harnctl {} OPERATION\n", claude::NAME);
    for op in claude::operations().filter(|op| op.handler.is_some()) {
        println!("  {:14}{}", op.name, op.usage);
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
    let Some((name, params)) = rest.split_first() else {
        return help();
    };
    if name == "--help" {
        return help();
    }
    let op = claude::operations()
        .find(|op| op.name == name)
        .ok_or("unknown operation, see harnctl --help")?;
    let handler = op
        .handler
        .ok_or_else(|| format!("{name} is not implemented"))?;
    match handler(params)? {
        Output::Json(value) => {
            println!("{}", serde_json::to_string_pretty(&value)?);
            Ok(())
        }
        Output::Exec(command) => process::replace(command),
    }
}
