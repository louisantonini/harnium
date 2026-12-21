use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use std::path::Path;

pub(crate) const BINDING: Binding = Binding::new(
    "cli.agents",
    "[--all] [--cwd DIR]  List native agent sessions as JSON",
    "claude agents --help · --json",
    &Implementation::cli(Target::Global(handle)),
)
.bind(Contract::read(
    "cli agents",
    || {
        vec![
            flag("all").help("Include completed background sessions"),
            option("cwd", "DIR").help("Filter sessions by existing working directory"),
        ]
    },
    Shape::Array(&Shape::Object(&[])),
));

pub const CONTROLS: &[Binding] = &[
    BINDING.input(
        "cli.agents.all",
        "all",
        "Include completed background sessions",
        "claude agents --help · --json --all",
    ),
    BINDING.input(
        "cli.agents.cwd",
        "cwd",
        "Filter sessions by working directory",
        "claude agents --help · --json --cwd",
    ),
];

#[derive(Debug, Default, PartialEq, Eq)]
struct AgentsArgs {
    all: bool,
    cwd: Option<String>,
}

fn handle(args: &[String]) -> Result<Output> {
    let native_args = build_args(args)?;
    let arg_refs: Vec<&str> = native_args.iter().map(String::as_str).collect();
    crate::harnesses::claude::interfaces::native::json(&arg_refs)
}

fn parse_args(args: &[String]) -> Result<AgentsArgs> {
    let mut parsed = AgentsArgs::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--all" {
            if parsed.all {
                return Err("duplicate --all flag".into());
            }
            parsed.all = true;
            i += 1;
        } else if let Some(raw) = arg.strip_prefix("--cwd=") {
            if parsed.cwd.is_some() {
                return Err("duplicate --cwd option".into());
            }
            parsed.cwd = Some(validate_cwd_dir(raw)?);
            i += 1;
        } else if arg == "--cwd" {
            if parsed.cwd.is_some() {
                return Err("duplicate --cwd option".into());
            }
            let raw = args.get(i + 1).ok_or("missing value for --cwd")?;
            parsed.cwd = Some(validate_cwd_dir(raw)?);
            i += 2;
        } else {
            return Err("expected cli agents [--all] [--cwd DIR]".into());
        }
    }
    Ok(parsed)
}

fn validate_cwd_dir(raw: &str) -> Result<String> {
    if raw.trim().is_empty() || raw.starts_with('-') || raw.chars().any(char::is_control) {
        return Err("invalid --cwd directory".into());
    }
    let path = Path::new(raw)
        .canonicalize()
        .map_err(|_| "--cwd directory does not exist")?;
    if !path.is_dir() {
        return Err("--cwd path is not a directory".into());
    }
    path.into_os_string()
        .into_string()
        .map_err(|_| "--cwd directory path is not valid UTF-8".into())
}

fn build_args(args: &[String]) -> Result<Vec<String>> {
    let parsed = parse_args(args)?;
    let mut native = vec!["agents".to_owned(), "--json".to_owned()];
    if parsed.all {
        native.push("--all".to_owned());
    }
    if let Some(cwd) = parsed.cwd {
        native.push("--cwd".to_owned());
        native.push(cwd);
    }
    Ok(native)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(prefix: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(format!("/tmp/{prefix}-{}-{n}-{nanos}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn builds_valid_native_args_and_canonicalizes_cwd() {
        let tmp = TempDir::new("claude-agents-unit");
        let real_dir = tmp.0.join("project");
        fs::create_dir_all(&real_dir).unwrap();
        let canonical = real_dir
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let link = tmp.0.join("project-link");
        symlink(&real_dir, &link).unwrap();
        let link_str = link.to_string_lossy().into_owned();
        let eq_flag = format!("--cwd={link_str}");

        assert_eq!(build_args(&args(&[])).unwrap(), ["agents", "--json"]);
        assert_eq!(
            build_args(&args(&["--all"])).unwrap(),
            ["agents", "--json", "--all"]
        );
        assert_eq!(
            build_args(&args(&["--cwd", &link_str])).unwrap(),
            ["agents", "--json", "--cwd", canonical.as_str()]
        );
        assert_eq!(
            build_args(&args(&[&eq_flag])).unwrap(),
            ["agents", "--json", "--cwd", canonical.as_str()]
        );
        assert_eq!(
            build_args(&args(&["--all", "--cwd", &link_str])).unwrap(),
            ["agents", "--json", "--all", "--cwd", canonical.as_str()]
        );
        assert_eq!(
            build_args(&args(&["--cwd", &link_str, "--all"])).unwrap(),
            ["agents", "--json", "--all", "--cwd", canonical.as_str()]
        );
        assert_eq!(
            build_args(&args(&["--all", &eq_flag])).unwrap(),
            ["agents", "--json", "--all", "--cwd", canonical.as_str()]
        );
        assert_eq!(
            build_args(&args(&[&eq_flag, "--all"])).unwrap(),
            ["agents", "--json", "--all", "--cwd", canonical.as_str()]
        );
    }

    #[test]
    fn rejects_invalid_and_non_readonly_arguments_before_provider() {
        let tmp = TempDir::new("claude-agents-neg");
        let dir = tmp.0.join("dir");
        fs::create_dir_all(&dir).unwrap();
        let dir_str = dir.to_string_lossy().into_owned();
        let file = tmp.0.join("plain.txt");
        fs::write(&file, "not a dir").unwrap();
        let file_str = file.to_string_lossy().into_owned();
        let missing_str = tmp.0.join("does-not-exist").to_string_lossy().into_owned();
        let eq_dir = format!("--cwd={dir_str}");
        let eq_file = format!("--cwd={file_str}");
        let eq_missing = format!("--cwd={missing_str}");

        for raw in [
            vec!["--json".into()],
            vec!["--help".into()],
            vec!["-h".into()],
            vec!["extra".into()],
            vec!["--all".into(), "--all".into()],
            vec!["--cwd".into()],
            vec!["--cwd=".into()],
            vec!["--cwd".into(), "".into()],
            vec!["--cwd".into(), "   ".into()],
            vec!["--cwd".into(), "--all".into()],
            vec!["--cwd=-x".into()],
            vec!["--cwd".into(), "bad\npath".into()],
            vec!["--cwd".into(), file_str.clone()],
            vec![eq_file],
            vec!["--cwd".into(), missing_str.clone()],
            vec![eq_missing],
            vec![
                "--cwd".into(),
                dir_str.clone(),
                "--cwd".into(),
                dir_str.clone(),
            ],
            vec![eq_dir.clone(), "--cwd".into(), dir_str.clone()],
            vec![eq_dir.clone(), eq_dir],
            vec!["--dangerously-skip-permissions".into()],
            vec!["--allow-dangerously-skip-permissions".into()],
            vec!["--permission-mode".into(), "plan".into()],
            vec!["--model".into(), "sonnet".into()],
            vec!["--effort".into(), "high".into()],
            vec!["--agent".into(), "demo".into()],
            vec!["--restricted".into()],
            vec!["--add-dir".into(), dir_str.clone()],
            vec!["--mcp-config".into(), "{}".into()],
            vec!["--strict-mcp-config".into()],
            vec!["--plugin-dir".into(), dir_str],
            vec!["--settings".into(), "{}".into()],
            vec!["--setting-sources".into(), "user".into()],
        ] {
            assert!(
                crate::harnesses::claude::dispatch(&BINDING, &raw).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
