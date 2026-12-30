use crate::core::{Binding, Output, Result, Target, contract::*};
use serde_json::json;
use std::{
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

const ROUTE: Target = Target::Call(create);

fn args() -> Vec<clap::Arg> {
    let mut args = vec![
        option("project", "DIR")
            .required(true)
            .help("Target workspace directory where .agents/hooks.json is created if absent"),
        option("matcher", "REGEX").help(
            "Non-empty tool name regex shared by --pre-tool-use and --post-tool-use (default *; requires at least one tool handler)",
        ),
    ];
    for op in BINDINGS {
        if let Some(input) = op.parameter {
            args.push(
                option(input, "EXECUTABLE")
                    .help(format!("{}. Path to an executable file (at least one hook required)", op.usage)),
            );
        }
    }
    args
}

const CREATE: Binding = Binding::new(
    "hooks.register.config",
    "Create .agents/hooks.json in an explicit workspace only if absent",
    &ROUTE,
)
.bind(Contract {
    path: "hook-config create",
    effect: Effect::Edit,
    args,
    response: Response::Json(Shape::Object(&[
        ("path", Shape::String),
        ("events", Shape::Array(&Shape::String)),
    ])),
});

pub const BINDINGS: &[Binding] = &[
    CREATE,
    CREATE.input(
        "hooks.SessionStart", "session-start",
        "Run SessionStart command hooks once when a new session starts and optionally inject steps",
    ),
    CREATE.input(
        "hooks.PreToolUse", "pre-tool-use",
        "Run regex-matched PreToolUse command hooks before tool execution to allow, deny, ask, override permissions, or overwrite arguments",
    ),
    CREATE.input(
        "hooks.PostToolUse", "post-tool-use",
        "Run regex-matched PostToolUse command hooks after tool completion to inspect results or overwriteResult",
    ),
    CREATE.input(
        "hooks.PreInvocation", "pre-invocation",
        "Run PreInvocation command hooks before each model call to inject steps or terminate the turn",
    ),
    CREATE.input(
        "hooks.PostInvocation", "post-invocation",
        "Run PostInvocation command hooks after model/tool invocation to inject steps or force continuation/termination",
    ),
    CREATE.input(
        "hooks.Stop", "stop",
        "Run Stop command hooks on loop termination with decision=continue to keep executing",
    ),

];

fn create(m: &crate::core::Inputs) -> Result<Output> {
    let project =
        Path::new(m.text("project").ok_or("missing project")?).canonicalize()?;
    if !project.is_dir() {
        return Err("expected a project directory".into());
    }
    let matcher = m.text("matcher");
    if let Some(value) = matcher
        && (value.trim().is_empty()
            || !(m.contains("pre-tool-use") || m.contains("post-tool-use")))
    {
        return Err("a nonempty matcher requires a tool handler".into());
    }
    let mut handlers = json!({});
    let mut names = vec![];
    for op in BINDINGS {
        let Some(input) = op.parameter else { continue };
        let Some(raw) = m.text(input) else {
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
    // A previous process may have crashed with this PID. Never reuse or remove its file.
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let mut attempt = 0;
    let (tmp, mut file) = loop {
        let path = dir.join(format!(".harnctl-hooks-{}-{attempt}", std::process::id()));
        match options.open(&path) {
            Ok(file) => break (path, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 63 => attempt += 1,
            Err(e) => return Err(e.into()),
        }
    };
    let publish = (|| -> Result<()> {
        writeln!(file, "{}", json!({"harnctl":handlers}))?;
        file.sync_all()?;
        drop(file);
        fs::hard_link(&tmp, &dest)?;
        Ok(())
    })();
    let cleanup = fs::remove_file(&tmp);
    publish?;
    cleanup.map_err(|e| {
        format!("created {} but could not remove {}: {e}", dest.display(), tmp.display())
    })?;
    Ok(Output::Json(json!({"path":dest,"events":names})))
}
