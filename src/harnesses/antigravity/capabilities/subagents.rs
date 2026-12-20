use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const TEST: &str = "tests/antigravity_subagents.py";
const LIMIT: u64 = 4 * 1024 * 1024;
const CHILD: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("registry_state", Shape::String),
    ("spawn_step", Shape::Nullable(&Shape::Integer)),
]);
const STEP: Shape = Shape::Object(&[
    ("step", Shape::Integer),
    ("type", Shape::String),
    ("status", Shape::String),
    ("source", Shape::String),
    ("created_at", Shape::String),
    ("model", Shape::Nullable(&Shape::String)),
]);
const EVENT: Shape = Shape::Object(&[
    ("root", Shape::String),
    ("child", Shape::String),
    ("event", Shape::String),
    ("model", Shape::Nullable(&Shape::String)),
    ("invocation", Shape::Nullable(&Shape::Integer)),
    ("fully_idle", Shape::Nullable(&Shape::Boolean)),
]);

fn parent_args() -> Vec<Arg> {
    vec![
        option("brain", "DIR")
            .required(true)
            .help("AGY brain directory containing conversation directories"),
        option("parent", "ID").required(true),
    ]
}

const fn local(handler: fn(&ArgMatches) -> Result<Output>, scope: &'static str) -> Implementation {
    Implementation {
        id: "agy-files",
        interface: "AGY conversation metadata on disk",
        custom: true,
        target: Target::Library(handler),
        tested: None,
    }
    .tested_on("1.5.31", TEST, scope)
}

fn activity_args() -> Vec<Arg> {
    let mut args = parent_args();
    args.extend([
        option("child", "ID").required(true),
        option("limit", "COUNT").help("Latest steps, 1 to 256 (default 20)"),
    ]);
    args
}

pub const INVENTORY: &[Operation] = &[
    Operation::new(
        "subagents.list",
        "List direct children recorded by a parent, including idle agents",
        "AGY 1.5.31 · <parent>/.system_generated/subagents/<child>.json",
        &[local(list, "Direct child ID, registry state and spawn index from an isolated Hydrogen invocation")],
    )
    .bind(Contract::read(
        "files subagent list",
        parent_args,
        Shape::Object(&[("parent", Shape::String), ("children", Shape::Array(&CHILD))]),
    )),
    Operation::new(
        "subagents.activity",
        "Read the latest recorded steps of a registered child without message content",
        "AGY 1.5.31 · <child>/.system_generated/logs/transcript.jsonl",
        &[local(activity, "Parent membership and step metadata from the child's native transcript")],
    )
    .bind(Contract::read(
        "files subagent activity",
        activity_args,
        Shape::Object(&[
            ("parent", Shape::String),
            ("child", Shape::String),
            ("steps", Shape::Array(&STEP)),
        ]),
    )),
    Operation::new(
        "subagents.events",
        "Filter AGY hook payloads on stdin by root and emit descendant lifecycle events as NDJSON",
        "AGY 1.5.31 · hooks.json · conversationId, rootConversationId, hookEventName, fullyIdle",
        &[Implementation {
            id: "agy-hook-input",
            interface: "Native AGY hook JSON on stdin",
            custom: false,
            target: Target::Library(events),
            tested: None,
        }.tested_on("1.5.31", TEST, "SessionStart, PreInvocation, PostInvocation and Stop records from one Hydrogen child, filtered by root")],
    )
    .bind(Contract {
        path: "hooks subagent events",
        args: || vec![option("root", "ID").required(true)],
        effect: Effect::Observe,
        response: Response::Stream(EVENT),
    }),
];

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn id<'a>(m: &'a ArgMatches, k: &str) -> Result<&'a str> {
    m.get_one::<String>(k)
        .map(String::as_str)
        .filter(|s| valid_id(s))
        .ok_or_else(|| format!("invalid --{k} conversation ID").into())
}

fn directory(root: &Path, parts: &[&str]) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for part in parts {
        path.push(part);
        if !path.symlink_metadata()?.is_dir() {
            return Err("expected AGY directory without symbolic links".into());
        }
    }
    Ok(path)
}

fn reader(path: &Path) -> Result<BufReader<fs::File>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err("expected regular AGY file".into());
    }
    Ok(BufReader::new(file))
}

fn child_info(dir: &Path, child: &str) -> Result<Value> {
    let mut data = Vec::new();
    reader(&dir.join(format!("{child}.json")))?
        .take(LIMIT + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err("oversized AGY child descriptor".into());
    }
    let v: Value = serde_json::from_slice(&data)?;
    if v["conversationId"] != child {
        return Err("child descriptor ID mismatch".into());
    }
    let item = json!({"id":child,"registry_state":v["state"].as_str(),"spawn_step":v["spawnStepIndex"].as_u64()});
    if !CHILD.accepts(&item) {
        return Err("invalid AGY child descriptor".into());
    }
    Ok(item)
}

fn inspect(m: &ArgMatches) -> Result<(PathBuf, PathBuf)> {
    let brain = Path::new(
        m.get_one::<String>("brain")
            .ok_or("missing brain directory")?,
    )
    .canonicalize()?;
    let parent = directory(&brain, &[id(m, "parent")?, ".system_generated"])?;
    Ok((brain, parent))
}

fn list(m: &ArgMatches) -> Result<Output> {
    let (_, parent) = inspect(m)?;
    let mut children = vec![];
    match parent.join("subagents").symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
        Ok(_) => {
            let dir = directory(&parent, &["subagents"])?;
            for entry in fs::read_dir(&dir)? {
                let path = entry?.path();
                if path.extension().is_none_or(|s| s != "json") {
                    continue;
                }
                let child = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| valid_id(s))
                    .ok_or("invalid child filename")?;
                if children.len() >= 4096 {
                    return Err("too many subagent records".into());
                }
                children.push(child_info(&dir, child)?);
            }
        }
    }
    children.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(Output::Json(
        json!({"parent":id(m,"parent")?,"children":children}),
    ))
}

fn records(mut input: impl BufRead, mut accept: impl FnMut(Value) -> Result<()>) -> Result<()> {
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if input.by_ref().take(LIMIT + 1).read_until(b'\n', &mut buf)? == 0 {
            return Ok(());
        }
        if buf.len() as u64 > LIMIT {
            return Err("oversized AGY record".into());
        }
        accept(serde_json::from_slice(&buf)?)?;
    }
}

fn activity(m: &ArgMatches) -> Result<Output> {
    let limit = m
        .get_one::<String>("limit")
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(20);
    if !(1..=256).contains(&limit) {
        return Err("--limit must be 1 to 256".into());
    }
    let child = id(m, "child")?;
    let (brain, parent) = inspect(m)?;
    child_info(&directory(&parent, &["subagents"])?, child)?;
    let logs = directory(&brain, &[child, ".system_generated", "logs"])?;
    let mut steps = VecDeque::with_capacity(limit);
    records(reader(&logs.join("transcript.jsonl"))?, |v| {
        let step = json!({
            "step": v["step_index"].as_u64(),
            "type": v["type"].as_str(),
            "status": v["status"].as_str(),
            "source": v["source"].as_str(),
            "created_at": v["created_at"].as_str(),
            "model": v["model"].as_str(),
        });
        if !STEP.accepts(&step) {
            return Err("invalid AGY transcript step".into());
        }
        if steps.len() == limit {
            steps.pop_front();
        }
        steps.push_back(step);
        Ok(())
    })?;
    Ok(Output::Json(
        json!({"parent":id(m,"parent")?,"child":child,"steps":steps}),
    ))
}

fn project_event(root: &str, v: &Value) -> Result<Option<Value>> {
    if v["rootConversationId"] != root || v["conversationId"] == root {
        return Ok(None);
    }
    let child = v["conversationId"]
        .as_str()
        .filter(|s| valid_id(s))
        .ok_or("invalid child ID")?;
    let name = match v["hookEventName"].as_str() {
        Some(name @ ("SessionStart" | "PreInvocation" | "PostInvocation" | "Stop")) => name,
        _ => return Ok(None),
    };
    let event = json!({
        "root": root,
        "child": child,
        "event": name,
        "model": v["modelName"].as_str(),
        "invocation": v["invocationNum"].as_u64(),
        "fully_idle": v["fullyIdle"].as_bool(),
    });
    if !EVENT.accepts(&event) {
        return Err("invalid AGY lifecycle event".into());
    }
    Ok(Some(event))
}

fn events(m: &ArgMatches) -> Result<Output> {
    let root = id(m, "root")?;
    let mut out = io::stdout().lock();
    records(io::stdin().lock(), |v| {
        if let Some(event) = project_event(root, &v)? {
            writeln!(
                out,
                "{}",
                json!({"meta":{"harness":"antigravity","capability":"subagents.events","implementation":"agy-hook-input","outcome":"observed"},"result":event})
            )?;
            out.flush()?;
        }
        Ok(())
    })?;
    Ok(Output::Streamed)
}

#[cfg(test)]
mod tests {
    use super::*;
    const ROOT: &str = "12345678-abcd-4567-89ab-000000000001";
    const CHILD_ID: &str = "12345678-abcd-4567-89ab-000000000002";

    #[test]
    fn only_descendant_lifecycle_records_pass() {
        let mut v = json!({"rootConversationId":ROOT, "conversationId":CHILD_ID,"hookEventName":"Stop","fullyIdle":false,"lastUserInput":"private"});
        let event = project_event(ROOT, &v).unwrap().unwrap();
        assert_eq!(event["fully_idle"], false);
        assert!(event.get("lastUserInput").is_none());
        assert!(project_event(CHILD_ID, &v).unwrap().is_none());
        v["hookEventName"] = json!("PreToolUse");
        assert!(project_event(ROOT, &v).unwrap().is_none());
        v["hookEventName"] = json!("SessionStart");
        v["conversationId"] = json!(ROOT);
        assert!(project_event(ROOT, &v).unwrap().is_none());
        v["conversationId"] = json!("../../invalid");
        assert!(project_event(ROOT, &v).is_err());
    }

    #[test]
    fn malformed_or_oversized_input_fails() {
        let mut n = 0;
        assert!(
            records(&b"{}\n{bad"[..], |_| {
                n += 1;
                Ok(())
            })
            .is_err()
        );
        assert_eq!(n, 1);
        assert!(records(&vec![b' '; LIMIT as usize + 1][..], |_| Ok(())).is_err());
    }

    #[test]
    fn child_descriptors_reject_mismatch_and_symlinks() {
        use std::os::unix::fs::symlink;
        let temp = std::env::temp_dir().join(format!("harnctl-child-{}", std::process::id()));
        fs::create_dir(&temp).unwrap();
        let path = temp.join(format!("{CHILD_ID}.json"));
        fs::write(
            &path,
            json!({"conversationId":ROOT,"state":"SUBAGENT_STATE_ALIVE"}).to_string(),
        )
        .unwrap();
        assert!(child_info(&temp, CHILD_ID).is_err());
        symlink(&path, temp.join(format!("{ROOT}.json"))).unwrap();
        assert!(child_info(&temp, ROOT).is_err());
        symlink(&temp, temp.join("subagents")).unwrap();
        assert!(directory(&temp, &["subagents"]).is_err());
        fs::remove_dir_all(temp).unwrap();
    }
}
