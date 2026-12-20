//! Read-only inspection of persisted Codex rollout metadata.

use crate::core::{Binding, Implementation, Mechanism, Output, Result, Target, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

const MAX_LINE_BYTES: usize = 1024 * 1024;

const RESPONSE_SHAPE: Shape =
    Shape::Object(&[("thread_id", Shape::String), ("file", Shape::String)]);

fn arguments() -> Vec<Arg> {
    vec![option("file", "PATH").required(true)]
}

pub const IDENTITY: Binding = Binding::new(
    "session.rollout.identity",
    "Read the persisted thread ID from rollout metadata",
    "<CODEX_HOME>/sessions/**/rollout-*.jsonl · session_meta.payload.id",
    &Implementation {
        id: "rollout-file",
        mechanism: Mechanism::Filesystem,
        custom: false,
        target: Target::Library(read_identity),
    },
)
.bind(Contract::read(
    "rollout session identity",
    arguments,
    RESPONSE_SHAPE,
));

pub const BINDINGS: &[Binding] = &[IDENTITY];

fn read_identity(matches: &ArgMatches) -> Result<Output> {
    let file_arg = matches
        .get_one::<String>("file")
        .ok_or("missing --file PATH")?;
    let path = Path::new(file_arg);
    let thread_id = extract_rollout_thread_id(path)?;
    Ok(Output::Json(json!({
        "thread_id": thread_id,
        "file": path.display().to_string(),
    })))
}

fn extract_rollout_thread_id(path: &Path) -> Result<String> {
    if !path.symlink_metadata()?.is_file() {
        return Err("expected regular rollout file".into());
    }
    read_header(BufReader::new(File::open(path)?))
}

fn read_header(reader: impl BufRead) -> Result<String> {
    let mut line = String::new();
    reader
        .take((MAX_LINE_BYTES + 1) as u64)
        .read_line(&mut line)?;
    if line.len() > MAX_LINE_BYTES {
        return Err("rollout metadata line exceeds bounded size".into());
    }
    let record: Value = serde_json::from_str(&line)?;
    if record["type"] != "session_meta" {
        return Err("expected session_meta as the first rollout record".into());
    }
    let id = record["payload"]["id"]
        .as_str()
        .filter(|id| super::is_uuid(id))
        .ok_or("missing or invalid session_meta thread ID")?;
    Ok(id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_the_bounded_header() {
        let header =
            r#"{"type":"session_meta","payload":{"id":"019d0000-0000-7000-8000-000000000001"}}"#;
        let data = format!("{header}\nnot-yet-complete");
        assert_eq!(
            read_header(data.as_bytes()).unwrap(),
            "019d0000-0000-7000-8000-000000000001"
        );
        for bad in [
            format!("{{}}\n{header}"),
            header.replace("019d", "xxxx"),
            " ".repeat(MAX_LINE_BYTES + 1) + header,
        ] {
            assert!(read_header(bad.as_bytes()).is_err());
        }
    }
}
