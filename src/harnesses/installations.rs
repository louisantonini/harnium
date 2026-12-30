mod installer;
pub use installer::{install, latest};
// Passive CLI discovery. Paths and package metadata are hints, never authorization to modify files.
use super::{HARNESSES, Harness};
use serde_json::{Value, json};
use std::{env, ffi::OsStr, fs, io::Read, os::unix::ffi::OsStrExt, path::Path};

fn metadata(path: &Path, command: &str) -> (Option<&'static str>, Option<String>) {
    let Some(parent) = path.parent() else {
        return (None, None);
    };
    let version = |s: &str| semver::Version::parse(s).ok().map(|v| v.to_string());
    let filename = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    if command == "claude" && parent.ends_with("claude/versions") {
        return (Some("Claude native"), version(filename));
    }
    for root in parent.ancestors().take(6) {
        let Some(dir) = root.parent() else { break };
        if dir.ends_with("Caskroom") || dir.ends_with("Cellar") {
            let v = path
                .strip_prefix(root)
                .ok()
                .and_then(|p| p.iter().next())
                .and_then(OsStr::to_str);
            return (
                Some("Homebrew"),
                v.and_then(|s| version(s.split(',').next()?)),
            );
        }
        let manifest = match command {
            "codex"
                if root.ends_with("bin")
                    && dir
                        .parent()
                        .is_some_and(|p| p.ends_with("standalone/releases")) =>
            {
                if let Some(data) = read_manifest(&dir.join("codex-package.json"))
                    && data["variant"] == "codex"
                    && data["entrypoint"] == "bin/codex"
                {
                    return (
                        Some("Codex standalone"),
                        data["version"].as_str().and_then(version),
                    );
                }
                continue;
            }
            "codex" => "@openai/codex",
            "claude" => "@anthropic-ai/claude-code",
            _ => continue,
        };
        if root.ends_with(Path::new("node_modules").join(manifest))
            && let Some(data) = read_manifest(&root.join("package.json"))
            && data["name"] == manifest
        {
            return (
                Some("Node package"),
                data["version"].as_str().and_then(version),
            );
        }
    }
    (None, None)
}

/// Read a small regular JSON manifest without following a final symlink.
pub fn read_manifest(path: &Path) -> Option<Value> {
    use std::os::unix::fs::OpenOptionsExt;
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let info = f.metadata().ok()?;
    if !info.is_file() || info.len() > 65536 {
        return None;
    }
    serde_json::from_reader(std::io::BufReader::new(f.take(65536))).ok()
}

pub fn command(kind: &str) -> &str {
    if kind == "antigravity" { "agy" } else { kind }
}

fn candidate(h: &Harness, entry: &Path, real: &Path) -> Value {
    let (source, version) = metadata(real, command(h.name));
    let in_range = version
        .as_deref()
        .map(|v| crate::compatibility::allows(h.version_requirement, v));
    json!({"path":entry.to_string_lossy(),"resolved":real.to_string_lossy(),"source":source,"version":version,"inRange":in_range})
}

/// Inspect a caller-selected executable without running it.
pub fn inspect_file(h: &Harness, path: &Path) -> std::io::Result<Value> {
    Ok(candidate(h, path, &path.canonicalize()?))
}

pub fn inspect(h: &Harness, path: &OsStr) -> Value {
    let command = command(h.name);
    let mut matches = Vec::new();
    let mut incomplete = false;
    for dir in env::split_paths(path) {
        if !dir.is_absolute() {
            incomplete = true;
            continue;
        }
        let entry = dir.join(command);
        let info = match entry.metadata() {
            Ok(info) => info,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                incomplete = true;
                continue;
            }
        };
        let Ok(name) = std::ffi::CString::new(entry.as_os_str().as_bytes()) else {
            incomplete = true;
            continue;
        };
        // SAFETY: name is a live NUL-terminated path throughout the call.
        if !info.is_file() || unsafe { libc::access(name.as_ptr(), libc::X_OK) } != 0 {
            continue;
        }
        let Ok(real) = entry.canonicalize() else {
            incomplete = true;
            continue;
        };
        if matches
            .iter()
            .any(|m: &Value| m["resolved"] == real.to_string_lossy().as_ref())
        {
            continue;
        }
        if matches.len() >= 8 {
            incomplete = true;
            break;
        }
        matches.push(candidate(h, &entry, &real));
    }
    json!({
        "kind":h.name, "command":command, "matches":matches,
        "incomplete":incomplete, "requirement":h.version_requirement
    })
}

/// Report candidates in PATH order, with an optional host-specific Claude PATH.
pub fn discover(path: &OsStr, claude_path: Option<&OsStr>) -> Vec<Value> {
    HARNESSES
        .iter()
        .map(|h| {
            inspect(
                h,
                if h.name == "claude" {
                    claude_path.unwrap_or(path)
                } else {
                    path
                },
            )
        })
        .collect()
}
