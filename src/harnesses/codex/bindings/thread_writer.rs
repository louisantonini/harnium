//! Read-only same-user inspection of Codex thread writer lock file holders on macOS.
//!
//! Checks only the exact `<CODEX_HOME>/thread-writer-locks/<uuid>.lock` path using `lsof`.
//! Never scans unrelated files or processes, and never infers terminal focus or exclusive access.

use crate::core::{Binding, Implementation, Mechanism, Output, Result, Target, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("thread_id", Shape::String),
    ("lock_file", Shape::String),
    ("exists", Shape::Boolean),
    ("holder_pids", Shape::Array(&Shape::Integer)),
]);

fn arguments() -> Vec<Arg> {
    vec![
        option("codex-home", "DIR")
            .required(true)
            .help("CODEX_HOME directory containing thread-writer-locks/<uuid>.lock"),
        option("thread", "UUID")
            .required(true)
            .help("Target thread UUID whose writer lock file to inspect"),
    ]
}

pub const OWNER: Binding = Binding::new(
    "thread.writer.owner",
    "Identify processes holding an open thread writer lock file. The holder may be an embedded terminal process or a shared daemon serving multiple threads. Ownership does not identify the foreground thread.",
    "macOS lsof · <CODEX_HOME>/thread-writer-locks/<thread-id>.lock",
    &Implementation {
        id: "local-process",
        mechanism: Mechanism::ProcessInspection,
        custom: true,
        target: Target::Library(inspect_writer),
    },
)
.bind(Contract::read("process thread writer", arguments, RESPONSE_SHAPE));

pub const BINDINGS: &[Binding] = &[OWNER];

fn inspect_writer(matches: &ArgMatches) -> Result<Output> {
    if !cfg!(target_os = "macos") {
        return Err("thread writer inspection requires macOS".into());
    }
    let home = Path::new(
        matches
            .get_one::<String>("codex-home")
            .ok_or("missing --codex-home")?,
    );
    let id = matches
        .get_one::<String>("thread")
        .filter(|s| super::is_uuid(s))
        .ok_or("invalid --thread UUID")?
        .to_ascii_lowercase();
    if !home.is_dir() {
        return Err("expected a Codex home directory".into());
    }
    let directory = home.join("thread-writer-locks");
    if directory.is_symlink() {
        return Err("expected a regular lock directory".into());
    }
    let file = directory.join(format!("{id}.lock"));
    let exists = match fs::symlink_metadata(&file) {
        Ok(meta) if meta.is_file() => true,
        Ok(_) => return Err("expected a regular lock file".into()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(err.into()),
    };
    let mut pids = BTreeSet::new();
    if exists {
        // SAFETY: geteuid has no arguments or preconditions.
        let uid = unsafe { libc::geteuid() }.to_string();
        let out = Command::new("/usr/sbin/lsof")
            .args(["-nP", "-a", "-u", &uid, "-t", "--"])
            .arg(&file)
            .output()?;
        if !out.status.success()
            && !(out.status.code() == Some(1) && out.stdout.is_empty() && out.stderr.is_empty())
        {
            return Err("could not inspect thread writer lock file".into());
        }
        for field in std::str::from_utf8(&out.stdout)?.lines() {
            pids.insert(field.parse::<u32>()?);
        }
    }
    Ok(Output::Json(
        json!({"thread_id": id, "lock_file":file,"exists":exists,"holder_pids":pids}),
    ))
}
