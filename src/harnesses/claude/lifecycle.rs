pub mod operations;
use crate::core::{Implementation, Operation, Output, Result, Target};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

pub const LAUNCH: Operation = Operation::new(
    "launch",
    "[--inspect-socket PATH] [--on EVENT EXECUTABLE]... [-- CLAUDE_ARGS...]",
    "claude --help · --settings and --bg",
    &[
        Implementation::native(Target::Global(|args| Ok(Output::Exec(launch(args)?))))
            .tested_on("2.1.332"),
    ],
);
pub const HELP: &str = "Each --on handler receives Claude hook JSON on stdin and returns native hook output on stdout.\n--inspect-socket (alias --draft-socket) enables full debugger access. Use an unused path in a private directory.";
fn launch(args: &[String]) -> Result<Command> {
    let mut rest = args;
    let mut cmd = Command::new(super::NAME);
    if let [flag, path, tail @ ..] = rest
        && matches!(flag.as_str(), "--inspect-socket" | "--draft-socket")
    {
        cmd.env(
            "BUN_INSPECT",
            super::conversation::inspector::endpoint(path)?,
        );
        rest = tail;
    }
    let mut hooks = std::collections::BTreeMap::<String, Vec<Value>>::new();
    while rest.first().is_some_and(|s| s == "--on") {
        let [_, event, handler, tail @ ..] = rest else {
            return Err("--on needs EVENT EXECUTABLE".into());
        };
        if event.is_empty() || !event.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Err("invalid hook event".into());
        }
        let path = Path::new(handler).canonicalize()?;
        if !path.is_file() || path.metadata()?.permissions().mode() & 0o111 == 0 {
            return Err("handler must be executable".into());
        }
        let path = path.to_str().ok_or("handler path must be UTF-8")?;
        // Claude runs command hooks in a shell. Treat the whole path as one word.
        let command = format!("'{}'", path.replace('\'', "'\\''"));
        hooks
            .entry(event.clone())
            .or_default()
            .push(json!({"type":"command","command":command}));
        rest = tail;
    }
    let forwarded = if rest.is_empty() {
        rest
    } else {
        rest.strip_prefix(&["--".to_string()])
            .ok_or("pass native Claude arguments after --")?
    };

    if !hooks.is_empty() {
        if forwarded
            .iter()
            .any(|a| a == "--settings" || a.starts_with("--settings="))
        {
            return Err("cannot combine --on with an explicit --settings override".into());
        }
        let hooks: serde_json::Map<_, _> = hooks
            .into_iter()
            .map(|(event, handlers)| (event, json!([{"hooks":handlers}])))
            .collect();
        cmd.arg("--settings")
            .arg(json!({"hooks":hooks}).to_string());
    }
    cmd.args(forwarded);
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn forwards_native_arguments_without_shell_expansion() {
        let a = ["--", "--append-system-prompt", "one $two 'three'"].map(str::to_owned);
        let cmd = launch(&a).unwrap();
        assert_eq!(
            cmd.get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>(),
            &a[1..]
        );
        assert_eq!(launch(&[]).unwrap().get_args().count(), 0);
    }

    #[test]
    fn repeated_handlers_are_preserved() {
        let cmd = launch(&args("--on Stop /bin/echo --on Stop /bin/echo")).unwrap();
        let settings: Value =
            serde_json::from_str(cmd.get_args().nth(1).unwrap().to_str().unwrap()).unwrap();
        assert_eq!(
            settings["hooks"]["Stop"][0]["hooks"]
                .as_array()
                .unwrap()
                .len(),
            2
        )
    }

    #[test]
    fn invalid_launch_arguments_fail_before_launch() {
        for raw in [
            "--on Stop",
            "--on Stop /",
            "--bg",
            "--on Stop /bin/echo -- --settings={}",
        ] {
            assert!(launch(&args(raw)).is_err());
        }
    }
}
