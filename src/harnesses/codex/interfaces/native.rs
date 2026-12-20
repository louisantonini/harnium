use crate::core::Result;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder};
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const TERM_GRACE: Duration = Duration::from_millis(250);
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

struct TempScope {
    created: PathBuf,
    root: PathBuf,
    home: PathBuf,
    codex_home: PathBuf,
}

impl TempScope {
    fn new() -> std::io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        let base = if base.as_os_str().is_empty() {
            PathBuf::from("/tmp")
        } else {
            base
        };
        let pid = std::process::id();
        for _ in 0..32 {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let candidate = base.join(format!("harnctl-codex-version-{pid}-{n}-{nanos}"));
            match DirBuilder::new().mode(0o700).create(&candidate) {
                Ok(()) => {
                    let mut scope = Self {
                        created: candidate.clone(),
                        root: candidate,
                        home: PathBuf::new(),
                        codex_home: PathBuf::new(),
                    };
                    scope.root = fs::canonicalize(&scope.created)?;
                    scope.home = scope.root.join("home");
                    scope.codex_home = scope.root.join("codex-home");
                    DirBuilder::new().mode(0o700).create(&scope.home)?;
                    DirBuilder::new().mode(0o700).create(&scope.codex_home)?;
                    return Ok(scope);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "failed to create unique codex version probe scope",
        ))
    }
}

impl Drop for TempScope {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.created);
    }
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn terminate_and_reap(&mut self) {
        let Some(mut child) = self.0.take() else {
            return;
        };
        if let Ok(pid) = i32::try_from(child.id()) {
            // SAFETY: sending SIGTERM to our own still-unreaped direct child PID.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
            if matches!(wait_with_timeout(&mut child, TERM_GRACE), Ok(Some(_))) {
                return;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate_and_reap();
    }
}

fn wait_with_timeout(
    child: &mut Child,
    timeout: Duration,
) -> std::io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(None);
        };
        thread::sleep(remaining.min(POLL_INTERVAL));
    }
}

fn read_bounded(reader: impl Read, max_bytes: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = Vec::new();
    reader.take((max_bytes + 1) as u64).read_to_end(&mut buf)?;
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    Ok((buf, truncated))
}

fn resolve_path_env() -> Option<OsString> {
    let path = std::env::var_os("PATH")?;
    let cwd = std::env::current_dir().ok()?;
    let entries = std::env::split_paths(&path).map(|entry| {
        if entry.as_os_str().is_empty() {
            cwd.clone()
        } else if entry.is_relative() {
            cwd.join(entry)
        } else {
            entry
        }
    });
    std::env::join_paths(entries).ok()
}

/// Probe `codex --version` inside a private disposable scope so helper artifacts
/// never touch the caller's `CODEX_HOME`, `HOME`, or working directory.
pub fn capture_version() -> Result<String> {
    capture_version_with(OsStr::new(super::super::NAME), VERSION_PROBE_TIMEOUT)
}

fn capture_version_with(program: &OsStr, timeout: Duration) -> Result<String> {
    let scope = TempScope::new()?;
    let mut command = Command::new(program);
    command
        .arg("--version")
        .current_dir(&scope.root)
        .env("CODEX_HOME", &scope.codex_home)
        .env("HOME", &scope.home)
        .env("TMPDIR", &scope.root)
        .env("XDG_CONFIG_HOME", &scope.home)
        .env("XDG_CACHE_HOME", &scope.home)
        .env("XDG_DATA_HOME", &scope.home)
        .env("XDG_STATE_HOME", &scope.home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(path) = resolve_path_env() {
        command.env("PATH", path);
    }

    let mut guard = ChildGuard(Some(command.spawn()?));
    let child = guard.0.as_mut().expect("child present");
    let stdout = child
        .stdout
        .take()
        .ok_or("missing codex --version stdout pipe")?;
    let stderr = child
        .stderr
        .take()
        .ok_or("missing codex --version stderr pipe")?;
    let stdout_reader = thread::spawn(move || read_bounded(stdout, MAX_OUTPUT_BYTES));
    let stderr_reader = thread::spawn(move || read_bounded(stderr, MAX_OUTPUT_BYTES));

    let status = match wait_with_timeout(guard.0.as_mut().expect("child present"), timeout) {
        Ok(Some(status)) => {
            guard.0 = None;
            status
        }
        Ok(None) => {
            guard.terminate_and_reap();
            return Err("codex --version timed out".into());
        }
        Err(err) => {
            guard.terminate_and_reap();
            return Err(err.into());
        }
    };

    if !status.success() {
        let (err_bytes, _) = stderr_reader
            .join()
            .map_err(|_| "codex --version stderr reader panicked")??;
        let detail = String::from_utf8_lossy(&err_bytes).trim().to_owned();
        if detail.is_empty() {
            return Err(format!("codex --version failed ({status})").into());
        }
        return Err(format!("codex --version failed ({status}): {detail}").into());
    }

    let _ = stderr_reader.join();
    let (out_bytes, truncated) = stdout_reader
        .join()
        .map_err(|_| "codex --version stdout reader panicked")??;
    if truncated {
        return Err("codex --version output exceeded bounded size".into());
    }
    Ok(String::from_utf8(out_bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn timeout_terminates_child_and_cleans_scope() {
        let dir = TempScope::new().expect("temp scope");
        let script = dir.root.join("slow-codex");
        fs::write(&script, "#!/bin/sh\nsleep 10\n").expect("write slow script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("chmod script");

        let err = capture_version_with(script.as_os_str(), Duration::from_millis(80))
            .expect_err("slow version probe must time out");
        assert!(err.to_string().contains("timed out"), "unexpected error: {err}");
    }
}
