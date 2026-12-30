use crate::core::Result;
use std::process::{Command, Stdio};

pub fn capture(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program)
        .args(args)
        .stderr(Stdio::inherit())
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "{program} {} failed ({})",
            args.first().copied().unwrap_or_default(),
            output.status
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}
