use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};
use std::path::Path;

pub(crate) const BINDING: Binding = Binding::new(
    "agents",
    "[--all] [--cwd DIR]  List native agent sessions as JSON",
    &Target::Call(handle),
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
        "agents.all",
        "all",
        "Include completed background sessions",
    ),
    BINDING.input(
        "agents.cwd",
        "cwd",
        "Filter sessions by working directory",
    ),
];

fn build_native_args(matches: &crate::core::Inputs) -> Result<Vec<String>> {
    let mut native = vec!["agents".to_owned(), "--json".to_owned()];
    if matches.enabled("all") {
        native.push("--all".to_owned());
    }
    if let Some(raw) = matches.text("cwd") {
        native.push("--cwd".to_owned());
        native.push(validate_cwd_dir(raw)?);
    }
    Ok(native)
}

fn handle(matches: &crate::core::Inputs) -> Result<Output> {
    let native = build_native_args(matches)?;
    let arg_refs: Vec<&str> = native.iter().map(String::as_str).collect();
    crate::harnesses::claude::interfaces::native::json(&arg_refs)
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

    fn parse_and_build(raw: &[String]) -> Result<Vec<String>> {
        let mut argv = vec!["agents"];
        argv.extend(raw.iter().map(String::as_str));
        let matches = BINDING
            .contract
            .expect("agents contract")
            .parser()
            .try_get_matches_from(argv).map(crate::core::Inputs::from)
            .map_err(|e| e.to_string())?;
        build_native_args(&matches)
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

        assert_eq!(parse_and_build(&args(&[])).unwrap(), ["agents", "--json"]);
        assert_eq!(
            parse_and_build(&args(&["--all"])).unwrap(),
            ["agents", "--json", "--all"]
        );
        assert_eq!(
            parse_and_build(&args(&["--cwd", &link_str])).unwrap(),
            ["agents", "--json", "--cwd", canonical.as_str()]
        );
        assert_eq!(
            parse_and_build(&args(&[&eq_flag])).unwrap(),
            ["agents", "--json", "--cwd", canonical.as_str()]
        );
        assert_eq!(
            parse_and_build(&args(&["--all", "--cwd", &link_str])).unwrap(),
            ["agents", "--json", "--all", "--cwd", canonical.as_str()]
        );
        assert_eq!(
            parse_and_build(&args(&["--cwd", &link_str, "--all"])).unwrap(),
            ["agents", "--json", "--all", "--cwd", canonical.as_str()]
        );
        assert_eq!(
            parse_and_build(&args(&["--all", &eq_flag])).unwrap(),
            ["agents", "--json", "--all", "--cwd", canonical.as_str()]
        );
        assert_eq!(
            parse_and_build(&args(&[&eq_flag, "--all"])).unwrap(),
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
                parse_and_build(&raw).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
