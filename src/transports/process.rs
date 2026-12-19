use crate::core::Result;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

pub fn replace(mut command: Command) -> Result<()> {
    Err(command.exec().into())
}

pub fn capture(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program)
        .args(args)
        .stderr(Stdio::inherit())
        .output()?;
    if !output.status.success() {
        return Err(format!("{program} {} failed ({})", args[0], output.status).into());
    }
    Ok(String::from_utf8(output.stdout)?)
}
