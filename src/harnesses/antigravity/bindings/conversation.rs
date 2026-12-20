use super::subagents::{
    STEP, brain_dir, directory, id, local, parse_limit, parse_step, read_last_steps_with_total,
    reader, records,
};
use crate::core::{Binding, Output, Result, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};

fn session_args() -> Vec<Arg> {
    vec![
        option("brain", "DIR")
            .required(true)
            .help("AGY brain directory containing conversation directories"),
        option("session", "UUID")
            .required(true)
            .help("Parent conversation UUID"),
    ]
}

fn activity_args() -> Vec<Arg> {
    let mut args = session_args();
    args.push(option("limit", "COUNT").help("Latest steps, 1 to 256 (default 20)"));
    args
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
    .derived()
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
