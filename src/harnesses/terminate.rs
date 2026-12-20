use crate::core::{Output, Result, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::json;

pub(super) fn arguments() -> Vec<Arg> {
    vec![
        option("project", "DIR").required(true),
        option("session", "ID").required(true),
        option("pid", "PID").required(true),
    ]
}

pub(super) const RESPONSE: Response = Response::Json(Shape::Object(&[
    ("pid", Shape::Integer),
    ("session_id", Shape::String),
    ("signal", Shape::String),
    ("exited", Shape::Boolean),
]));

pub(super) fn pid(m: &ArgMatches) -> Result<i32> {
    let pid = m
        .get_one::<String>("pid")
        .ok_or("missing pid")?
        .parse::<i32>()?;
    if pid <= 1 {
        return Err("invalid pid".into());
    }
    let tty = std::process::Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "tty="])
        .output()?;
    if !tty.status.success()
        || !String::from_utf8_lossy(&tty.stdout)
            .trim()
            .starts_with("tty")
    {
        return Err("expected an interactive terminal".into());
    }
    Ok(pid)
}

pub(super) fn request(pid: i32, session: &str) -> Result<Output> {
    if pid <= 1 {
        return Err("invalid pid".into());
    }
    // SAFETY: only a positive single-process ID revalidated by the harness adapter.
    if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    loop {
        // SAFETY: signal zero checks existence without sending another signal.
        if unsafe { libc::kill(pid, 0) } != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                break;
            }
            return Err(err.into());
        }
        if std::time::Instant::now() >= deadline {
            return Err("exit not confirmed after SIGTERM".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(Output::Json(
        json!({"pid":pid,"session_id":session,"signal":"SIGTERM","exited":true}),
    ))
}
