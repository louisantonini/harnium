use crate::core::{Implementation, Operation, Output, Result, Target, contract::*};
use serde_json::json;
use std::{
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

const ROUTE: Implementation = Implementation {
    id: "hooks-json",
    interface: "workspace .agents/hooks.json",
    custom: false,
    target: Target::Library(create),
    tested: None,
}.tested_on(
    "1.5.31",
    "tests/antigravity_hooks.py",
    "Disposable ACP workspace, context delivery, steering via PreInvocation after tool completion, read veto and allowed control, stop",
);

fn args() -> Vec<clap::Arg> {
    let mut args = vec![
        option("project", "DIR").required(true),
        option("matcher", "REGEX")
            .help("Tool name matcher shared by pre and post tool handlers (default *)"),
    ];
    for op in INVENTORY {
        if let Some(input) = op.parameter {
            args.push(option(input, "EXECUTABLE").help(op.usage));
        }
    }
    args
}

pub const INVENTORY: &[Operation] = &[
    Operation::new(
        "hooks.register.config",
        "Create .agents/hooks.json in an explicit workspace only if absent",
        "agy-customizations/docs/hooks.md · File Format",
        &[ROUTE],
    ).bind(Contract {
        path:"hooks create",
        effect:Effect::Edit,
        args,
        response:Response::Json(Shape::Object(&[
            ("path",Shape::String),
            ("events",Shape::Array(&Shape::String)),
        ])),
    }),
    Operation::new(
        "hooks.SessionStart",
        "Run SessionStart command hooks once when a new session starts and optionally inject steps",
        "agy-customizations/docs/hooks.md; hooks_pb.SessionStartHookArgs/Result; hookcaller.CallSessionStartHook",
        &[ROUTE],
    ).parameter("hooks create", "session-start"),
    Operation::new(
        "hooks.PreToolUse",
        "Run regex-matched PreToolUse command hooks before tool execution to allow, deny, ask, override permissions, or overwrite arguments",
        "agy-customizations/docs/hooks.md; hooks_pb.PreToolHookArgs/Result; hookcaller.CallPreToolHook",
        &[ROUTE],
    ).parameter("hooks create", "pre-tool-use"),
    Operation::new(
        "hooks.PostToolUse",
        "Run regex-matched PostToolUse command hooks after tool completion to inspect results or overwriteResult",
        "agy-customizations/docs/hooks.md; hooks_pb.PostToolHookArgs/Result; hookcaller.CallPostToolHook",
        &[ROUTE],
    ).parameter("hooks create", "post-tool-use"),
    Operation::new(
        "hooks.PreInvocation",
        "Run PreInvocation command hooks before each model call to inject steps or terminate the turn",
        "agy-customizations/docs/hooks.md; hooks_pb.PreInvocationHookArgs/Result; hookcaller.CallPreInvocationHook",
        &[ROUTE],
    ).parameter("hooks create", "pre-invocation"),
    Operation::new(
        "hooks.PostInvocation",
        "Run PostInvocation command hooks after model/tool invocation to inject steps or force continuation/termination",
        "agy-customizations/docs/hooks.md; hooks_pb.PostInvocationHookArgs/Result; hookcaller.CallPostInvocationHook",
        &[ROUTE],
    ).parameter("hooks create", "post-invocation"),
    Operation::new(
        "hooks.Stop",
        "Run Stop command hooks on loop termination with decision=continue to keep executing",
        "agy-customizations/docs/hooks.md; hooks_pb.StopHookArgs/Result; hookcaller.CallStopHook",
        &[ROUTE],
    ).parameter("hooks create", "stop"),

];

fn create(m: &clap::ArgMatches) -> Result<Output> {
    let project =
        Path::new(m.get_one::<String>("project").ok_or("missing project")?).canonicalize()?;
    if !project.is_dir() {
        return Err("expected a project directory".into());
    }
    let matcher = m.get_one::<String>("matcher");
    if let Some(value) = matcher
        && (value.trim().is_empty()
            || !(m.contains_id("pre-tool-use") || m.contains_id("post-tool-use")))
    {
        return Err("a nonempty matcher requires a tool handler".into());
    }
    let mut handlers = json!({});
    let mut names = vec![];
    for op in INVENTORY {
        let Some(input) = op.parameter else { continue };
        let Some(raw) = m.get_one::<String>(input) else {
            continue;
        };
        let path = Path::new(raw).canonicalize()?;
        let meta = path.metadata()?;
        if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
            return Err(format!("--{input} requires an executable file").into());
        }
        let text = path.to_str().ok_or("expected UTF-8 executable path")?;
        if text.contains(['\n', '\r', '~']) {
            return Err("unsupported characters in hook path".into());
        }
        let command = format!("'{}'", text.replace('\'', "'\\''"));
        let handler = json!({"type":"command","command":command});
        let name = op
            .name
            .strip_prefix("hooks.")
            .ok_or("invalid hook operation")?;
        names.push(name);
        handlers[name] = if matches!(name, "PreToolUse" | "PostToolUse") {
            json!([{"matcher":matcher.map(String::as_str).unwrap_or("*"),"hooks":[handler]}])
        } else {
            json!([handler])
        };
    }
    if names.is_empty() {
        return Err("at least one hook executable is required".into());
    }
    let dir = project.join(".agents");
    match fs::create_dir(&dir) {
        Err(e)
            if e.kind() == std::io::ErrorKind::AlreadyExists
                && dir.symlink_metadata()?.is_dir() => {}
        result => result?,
    }
    let dest = dir.join("hooks.json");
    let tmp = dir.join(format!(".harnctl-hooks-{}", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let publish = (|| -> Result<()> {
        writeln!(file, "{}", json!({"harnctl":handlers}))?;
        file.sync_all()?;
        fs::hard_link(&tmp, &dest)?;
        Ok(())
    })();
    let cleanup = fs::remove_file(tmp);
    publish?;
    cleanup?;
    Ok(Output::Json(json!({"path":dest,"events":names})))
}
