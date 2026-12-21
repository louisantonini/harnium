use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

const INSTANCE: Shape = Shape::Object(&[
    ("pid", Shape::Integer),
    ("terminal", Shape::Nullable(&Shape::String)),
    ("project", Shape::String),
    ("attachable", Shape::Boolean),
    (
        "conversation_ids",
        Shape::Nullable(&Shape::Array(&Shape::String)),
    ),
]);

use crate::harnesses::terminate as signal;

fn terminate_args() -> Vec<clap::Arg> {
    let mut args = signal::arguments();
    for arg in &mut args {
        *arg = match arg.get_id().as_str() {
            "project" => arg
                .clone()
                .help("Exact working directory of the target AGY process (see `process instance list`)"),
            "session" => arg
                .clone()
                .help("Target conversation UUID from `process instance list` (must be the sole open presence ID)"),
            "pid" => arg
                .clone()
                .help("Interactive AGY process ID (> 1, attached to a tty; sends SIGTERM after verifying inactivity)"),
            _ => arg.clone(),
        };
    }
    args.push(
        option("terminal", "TTY")
            .required(true)
            .help("TTY name matching the target process in `process instance list` (e.g. ttys001)"),
    );
    args.push(
        option("brain", "DIR")
            .required(true)
            .help("Absolute non-symlink AGY brain directory containing <session>/.system_generated/logs/transcript.jsonl"),
    );
    args.push(
        option("expect-step", "INDEX")
            .required(true)
            .help("Expected last completed PLANNER_RESPONSE step index (non-negative integer inactivity guard before SIGTERM)"),
    );
    args
}

pub const TERMINATE: Binding = Binding::new(
 "instance.terminate",
 "Request exit by project, conversation, PID, tty and completed step. The caller must verify live inactivity.",
 "POSIX SIGTERM · AGY terminal presence and recorded conversation step",
 &Implementation { id:"process-signal",mechanism:crate::core::Mechanism::ProcessSignal,custom:true,target:Target::Library(terminate) },
).bind(Contract{
 path:"process instance terminate",
 args:terminate_args,
 effect:Effect::Stop,
 response:signal::RESPONSE
});

fn terminate(m: &clap::ArgMatches) -> Result<Output> {
    use super::subagents::{brain_dir, directory, id, read_last_steps};
    let pid = signal::pid(m)?;
    let sid = id(m, "session")?;
    let tty = m.get_one::<String>("terminal").unwrap();
    let step = m.get_one::<String>("expect-step").unwrap().parse::<u64>()?;
    let logs = directory(&brain_dir(m)?, &[sid, ".system_generated", "logs"])?;
    let Output::Json(result) = discover(m)? else {
        return Err("missing process list".into());
    };
    let mut owners = result["instances"].as_array().unwrap().iter().filter(|i| {
        i["conversation_ids"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == sid))
    });
    let row = owners.next().ok_or("no matching AGY process")?;
    if owners.next().is_some()
        || row["pid"] != pid
        || row["terminal"] != tty.as_str()
        || row["conversation_ids"] != json!([sid])
    {
        return Err("expected one matching AGY terminal".into());
    }
    let steps = read_last_steps(&logs, 1)?;
    let last = steps.back().ok_or("no recorded activity")?;
    if last["step"] != step || last["type"] != "PLANNER_RESPONSE" || last["status"] != "DONE" {
        return Err("expected unchanged completed AGY response".into());
    }
    signal::request(pid, sid)
}

pub const DISCOVER: Binding = Binding::new(
    "instance.terminal.list",
    "List same-user AGY processes in the exact working directory and IDs from open presence files (macOS). Some clients have no presence file.",
    "macOS ps uid/tty/comm and lsof cwd plus open antigravity-cli/presence/<UUID>.lock files",
    &Implementation {
        id: "terminal-process",
        mechanism: crate::core::Mechanism::ProcessInspection,
        custom: true,
        target: Target::Library(discover),
    },
)
.bind(Contract::read(
    "process instance list",
    || {
        vec![
            option("project", "DIR")
                .required(true)
                .help("Exact canonical working directory to match same-user AGY process cwds (macOS)"),
        ]
    },
    Shape::Object(&[("instances", Shape::Array(&INSTANCE))]),
));

fn presence_ids(fields: &[u8]) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let mut numeric = false;
    for field in fields.split(|b| *b == 0) {
        let field = field.strip_prefix(b"\n").unwrap_or(field);
        if let Some(fd) = field.strip_prefix(b"f") {
            numeric = !fd.is_empty() && fd.iter().all(u8::is_ascii_digit);
        } else if numeric && let Some(name) = field.strip_prefix(b"n") {
            let Ok(name) = std::str::from_utf8(name) else {
                continue;
            };
            let path = Path::new(name);
            if path
                .parent()
                .is_some_and(|p| p.ends_with("antigravity-cli/presence"))
                && let Some(id) = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.strip_suffix(".lock"))
                && super::valid_id(id)
            {
                ids.insert(id.to_ascii_lowercase());
            }
        }
    }
    ids
}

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
        let files = Command::new("/usr/sbin/lsof")
            .args([
                "-nP",
                "-a",
                "-u",
                &uid,
                "-p",
                &pid.to_string(),
                "-c",
                "/^(agy|antigravity)$/",
                "-F0fn",
            ])
            .output()?;
        let ids = files.status.success().then(|| presence_ids(&files.stdout));
        instances.push(json!({
            "pid":pid, "terminal":tty, "project":project, "attachable":false, "conversation_ids":ids,
        }));
    }
    Ok(Output::Json(json!({"instances":instances})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_open_presence_files_identify_conversations() {
        let a = "11111111-aaaa-4444-8888-111111111111";
        let b = "22222222-bbbb-4444-8888-222222222222";
        let dir = "/home/with spaces/.gemini/antigravity-cli/presence";
        let fields = format!(
            "p123\0\nfcwd\0n{dir}/{a}.lock\0\nf2\0n/other/presence/{a}.lock\0\nf3\0n{dir}/invalid.lock\0"
        );
        assert!(presence_ids(fields.as_bytes()).is_empty());
        let fields = format!("f4\0n{dir}/{b}.lock\0\nf5\0n{dir}/{a}.lock\0\nf6\0n{dir}/{b}.lock\0");
        assert_eq!(
            presence_ids(fields.as_bytes()),
            BTreeSet::from([a.to_owned(), b.to_owned()])
        );
    }
}
