use crate::core::{Output, Result, process};
use std::path::PathBuf;
pub fn capture(args: &[&str]) -> Result<String> {
    process::capture(super::super::NAME, args)
}
pub fn json(args: &[&str]) -> Result<Output> {
    Ok(Output::Json(serde_json::from_str(&capture(args)?)?))
}
pub(crate) fn env_dir_var(name: &str) -> Result<Option<PathBuf>> {
    let Ok(value) = std::env::var(name) else {
        return Ok(None);
    };
    if value.trim().is_empty() {
        return Ok(None);
    }
    if value.chars().any(char::is_control) {
        return Err(format!("invalid {name}").into());
    }
    Ok(Some(PathBuf::from(value)))
}
pub(crate) fn config_dir() -> Result<PathBuf> {
    if let Some(dir) = env_dir_var("CLAUDE_CONFIG_DIR")? {
        return Ok(dir);
    }
    if let Some(home) = env_dir_var("HOME")? {
        return Ok(home.join(".claude"));
    }
    Err("neither CLAUDE_CONFIG_DIR nor HOME is set".into())
}
