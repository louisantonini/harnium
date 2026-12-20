use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use serde_json::json;
use std::path::Path;
use std::process::Command;

const INSTANCE: Shape = Shape::Object(&[
    ("pid", Shape::Integer),
    ("terminal", Shape::Nullable(&Shape::String)),
    ("project", Shape::String),
    ("attachable", Shape::Boolean),
]);

pub const DISCOVER: Operation = Operation::new(
    "instance.terminal.list",
    "List same-user AGY processes with or without a terminal in the exact working directory (macOS)",
    "macOS lsof cwd and ps uid, tty and executable name",
    &[Implementation {
        id: "terminal-process",
        interface: "lsof and ps",
        custom: true,
        target: Target::Library(discover),
        tested: None,
    }
    .tested_on(
        "1.5.31",
        "tests/antigravity.py",
        "owned isolated macOS PTY and headless ACP processes, metadata only",
    )],
)
.bind(Contract::read(
    "process instance list",
    || vec![option("project", "DIR").required(true)],
    Shape::Object(&[("instances", Shape::Array(&INSTANCE))]),
));

fn discover(m: &clap::ArgMatches) -> Result<Output> {
    if !cfg!(target_os = "macos") {
        return Err("process discovery requires macOS".into());
    }
    let project =
        Path::new(m.get_one::<String>("project").ok_or("missing project")?).canonicalize()?;
    if !project.is_dir() {
        return Err("project is not a directory".into());
    }
    // SAFETY: geteuid has no arguments or preconditions.
    let uid = unsafe { libc::geteuid() }.to_string();
    let matches = Command::new("/usr/sbin/lsof")
        .args([
            "-nP",
            "-a",
            "-u",
            &uid,
            "-d",
            "cwd",
            "-c",
            "/^(agy|antigravity)$/",
            "-Fpc",
        ])
        .arg(&project)
        .output()?;
    if !matches.status.success()
        && !(matches.status.code() == Some(1)
            && matches.stdout.is_empty()
            && matches.stderr.is_empty())
    {
        return Err("could not enumerate AGY processes".into());
    }
    let mut instances = Vec::new();
    for pid in std::str::from_utf8(&matches.stdout)?
        .lines()
        .filter_map(|s| s.strip_prefix('p').and_then(|v| v.parse::<u32>().ok()))
    {
        let metadata = Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "uid=,tty=,comm="])
            .output()?;
        if !metadata.status.success() {
            continue;
        }
        let line = std::str::from_utf8(&metadata.stdout)?.trim();
        let mut parts = line.split_whitespace();
        if parts.next() != Some(uid.as_str()) {
            continue;
        }
        let tty = parts.next().filter(|v| v.starts_with("tty"));
        let exe = parts.collect::<Vec<_>>().join(" ");
        if !matches!(
            Path::new(&exe).file_name().and_then(|s| s.to_str()),
            Some("agy" | "antigravity")
        ) {
            continue;
        }
        instances.push(json!({"pid":pid,"terminal":tty,"project":project,"attachable":false}));
    }
    Ok(Output::Json(json!({"instances":instances})))
}
