use super::acp::acp_child::{
    ChildTarget, find_parents_of, resolve_authoritative_profile, verify_child_ancestry,
    verify_project_and_neutral,
};
use super::acp::verify_root_session_in_project;
use super::subagents::{
    STEP, brain_dir, directory, id, local, parse_limit, parse_step, read_last_steps_with_total,
    reader, records,
};
use crate::core::{Binding, Output, Result, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::io::ErrorKind;

fn session_args() -> Vec<Arg> {
    vec![
        option("brain", "DIR")
            .required(true)
            .help("Absolute non-symlink AGY brain directory containing conversation directories"),
        option("session", "UUID")
            .required(true)
            .help("Parent conversation UUID (see `cli conversations list` or `acp session list`)"),
    ]
}

fn activity_args() -> Vec<Arg> {
    let mut args = session_args();
    args.push(option("limit", "COUNT").help("Latest steps, 1 to 256 (default 20)"));
    args
}

fn resolve_args() -> Vec<Arg> {
    vec![
        option("project", "DIR")
            .required(true)
            .help("Canonical non-symlink project directory (excluding /var/empty)"),
        option("session", "UUID")
            .required(true)
            .help("Root or child conversation UUID to resolve"),
    ]
}

pub const BINDINGS: &[Binding] = &[
    Binding::new(
        "session.activity",
        "Read the latest recorded steps of a parent conversation without message content",
        "AGY 1.5.31 · <session>/.system_generated/logs/transcript.jsonl",
        &local(activity),
    )
    .bind(Contract::read(
        "conversation activity",
        activity_args,
        Shape::Object(&[
            ("session", Shape::String),
            ("limit", Shape::Integer),
            ("total_steps", Shape::Integer),
            ("omitted_steps", Shape::Integer),
            ("truncated", Shape::Boolean),
            ("truncation_reason", Shape::Nullable(&Shape::String)),
            ("steps", Shape::Array(&STEP)),
        ]),
    )),
    Binding::new(
        "session.metadata",
        "Read persisted transcript metadata of a parent conversation without message content",
        "AGY 1.5.31 · <session>/.system_generated/logs/transcript.jsonl",
        &local(metadata),
    )
    .bind(Contract::read(
        "conversation metadata",
        session_args,
        Shape::Object(&[
            ("session", Shape::String),
            ("step_count", Shape::Integer),
            ("last_step", Shape::Nullable(&STEP)),
            ("model", Shape::Nullable(&Shape::String)),
        ]),
    )),
    Binding::new(
        "session.resolve",
        "Resolve a scoped root or child conversation ID to its direct parent, root, and canonical project from authoritative HOME and ACP session/list without loading transcripts or inferring liveness",
        "AGY 1.5.31 · <parent>/.system_generated/subagents/<child>.json · agy acp session/list",
        &local(resolve),
    )
    .bind(Contract::read(
        "conversation resolve",
        resolve_args,
        Shape::Object(&[
            ("session_id", Shape::String),
            ("parent_id", Shape::Nullable(&Shape::String)),
            ("root_id", Shape::String),
            ("project", Shape::String),
        ]),
    )),
    super::subagents::ROOT_TRANSCRIPT,
];

fn activity(m: &ArgMatches) -> Result<Output> {
    let limit = parse_limit(m)?;
    let session = id(m, "session")?;
    let brain = brain_dir(m)?;
    let logs = directory(&brain, &[session, ".system_generated", "logs"])?;
    let (steps, total_steps) = read_last_steps_with_total(&logs, limit)?;
    let omitted_steps = total_steps.saturating_sub(steps.len() as u64);
    let truncated = omitted_steps > 0;
    Ok(Output::Json(json!({
        "session": session,
        "limit": limit,
        "total_steps": total_steps,
        "omitted_steps": omitted_steps,
        "truncated": truncated,
        "truncation_reason": truncated.then_some("tail_limit"),
        "steps": steps,
    })))
}

fn metadata(m: &ArgMatches) -> Result<Output> {
    let session = id(m, "session")?;
    let brain = brain_dir(m)?;
    let logs = directory(&brain, &[session, ".system_generated", "logs"])?;
    let mut step_count: u64 = 0;
    let mut last_step: Option<Value> = None;
    let mut latest_model: Option<String> = None;
    records(reader(&logs.join("transcript.jsonl"))?, |v| {
        let step = parse_step(&v)?;
        step_count += 1;
        if let Some(model) = step["model"].as_str() {
            latest_model = Some(model.to_owned());
        }
        last_step = Some(step);
        Ok(())
    })?;
    Ok(Output::Json(json!({
        "session": session,
        "step_count": step_count,
        "last_step": last_step,
        "model": latest_model,
    })))
}

/// Resolve a scoped root or child conversation ID under authoritative `$HOME` and `--project`.
fn resolve(m: &ArgMatches) -> Result<Output> {
    let session = id(m, "session")?;
    let raw_project = m
        .get_one::<String>("project")
        .ok_or("missing --project directory")?;
    let (project, ws, neutral) = verify_project_and_neutral(raw_project)?;
    let (home, brain) = resolve_authoritative_profile()?;
    match brain.join(session).symlink_metadata() {
        Ok(meta) if !meta.is_dir() => {
            return Err("expected AGY directory without symbolic links".into());
        }
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    let parents = find_parents_of(&brain, session)?;
    let (parent_id, root_id) = match parents.len() {
        0 => {
            verify_root_session_in_project(&project, &home, session)?;
            (None, session.to_owned())
        }
        1 => {
            let parent = parents[0].as_str();
            if parent == session {
                return Err("cycle in subagent parent chain".into());
            }
            let target = ChildTarget {
                parent,
                home: home.clone(),
                brain: brain.clone(),
            };
            let verified = verify_child_ancestry(&ws, session, &target, &neutral)?;
            verify_root_session_in_project(&project, &home, &verified.root)?;
            (Some(parent.to_owned()), verified.root)
        }
        _ => return Err("ambiguous parent for child session".into()),
    };
    Ok(Output::Json(json!({
        "session_id": session,
        "parent_id": parent_id,
        "root_id": root_id,
        "project": project,
    })))
}
