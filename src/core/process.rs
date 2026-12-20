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
        return Err(format!(
            "{program} {} failed ({})",
            args.first().copied().unwrap_or_default(),
            output.status
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// Check a quiet output pipe without emitting a synthetic event.
pub fn output_disconnected() -> std::io::Result<bool> {
    let mut fd = libc::pollfd {
        fd: libc::STDOUT_FILENO,
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: fd is a single initialized pollfd valid for the duration of poll.
    if unsafe { libc::poll(&mut fd, 1, 0) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(fd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0)
}
