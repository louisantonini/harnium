use super::inspector;
use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_SESSION_FILE_BYTES: u64 = 64 * 1024;

const ATTACHMENT_SHAPE: Shape = Shape::Object(&[
    ("available", Shape::Boolean),
    ("kind", Shape::String),
    ("reason", Shape::Nullable(&Shape::String)),
    ("socket", Shape::Nullable(&Shape::String)),
]);

const SESSION_RECORD_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("session_id", Shape::String),
    ("pid", Shape::Integer),
    ("cwd", Shape::String),
    ("kind", Shape::String),
    ("name", Shape::Nullable(&Shape::String)),
    ("status", Shape::Nullable(&Shape::String)),
    ("version", Shape::Nullable(&Shape::String)),
    ("entrypoint", Shape::Nullable(&Shape::String)),
    ("started_at", Shape::Nullable(&Shape::Integer)),
    ("updated_at", Shape::Nullable(&Shape::Integer)),
    ("live", Shape::Boolean),
    ("attachment", ATTACHMENT_SHAPE),
]);

const SKIPPED_SHAPE: Shape = Shape::Object(&[
    ("stale", Shape::Integer),
    ("invalid", Shape::Integer),
    ("other_project", Shape::Integer),
    ("other_kind", Shape::Integer),
]);

const DISCOVER_SHAPE: Shape = Shape::Object(&[
    ("project", Shape::Nullable(&Shape::String)),
    ("sessions", Shape::Array(&SESSION_RECORD_SHAPE)),
    ("skipped", SKIPPED_SHAPE),
]);

use crate::harnesses::terminate as signal;

pub const TERMINATE: Binding = Binding::new(
    "instance.terminate",
    "Request exit of one idle interactive Claude process by project, session, PID and start time",
    "POSIX SIGTERM · Claude live registry identity and idle status",
    &Implementation {
        id: "process-signal",
        mechanism: crate::core::Mechanism::ProcessSignal,
        custom: true,
        target: Target::Global(terminate),
    },
)
.derived()
.bind(Contract {
    path: "process instance terminate",
    args: || {
        let mut args = signal::arguments();
        args.push(option("started-at", "MILLIS").required(true));
        args
    },
    effect: Effect::Stop,
    response: signal::RESPONSE,
});

fn terminate(args: &[String]) -> Result<Output> {
    let m = TERMINATE
        .contract
        .unwrap()
        .parser()
        .no_binary_name(true)
        .try_get_matches_from(args)?;
    let pid = signal::pid(&m)?;
    let sid = m.get_one::<String>("session").unwrap();
    let started = m.get_one::<String>("started-at").unwrap().parse::<i64>()?;
    let project = validate_project_dir(m.get_one::<String>("project").unwrap())?;
    let (sessions, _) = scan_registry(
        &resolve_sessions_dir()?,
        None,
        None,
        Some("interactive"),
        current_uid(),
        query_live_process,
    )?;
    let mut owners = sessions.iter().filter(|s| s.session_id == *sid);
    let row = owners.next().ok_or("no matching Claude session")?;
    if owners.next().is_some()
        || row.pid != pid as u64
        || Path::new(&row.cwd) != project
        || row.started_at != Some(started)
        || row.entrypoint.as_deref() != Some("cli")
        || row.status.as_deref() != Some("idle")
    {
        return Err("expected one matching idle interactive Claude client".into());
    }
    signal::request(pid, sid)
}

pub const DISCOVER: Binding = Binding::new(
    "session.discover",
    "[--project DIR] [--socket PATH]  Discover registered Claude processes. Status applies to one process. Several processes may share a session ID.",
    "<CLAUDE_CONFIG_DIR>/sessions/*.json · opt-in inspector socket",
    &Implementation {
        id: "sessions-registry",
        mechanism: crate::core::Mechanism::Filesystem,
        custom: false,
        target: Target::Global(handle),
    },
)
.derived()
.bind(Contract::read(
    "registry session discover",
    || vec![option("project", "DIR"), option("socket", "PATH")],
    DISCOVER_SHAPE,
));

const PEER_FEATURES_SHAPE: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("kind", Shape::String),
    ("protocol", Shape::Nullable(&Shape::Integer)),
    ("features", Shape::Nullable(&Shape::Array(&Shape::String))),
    ("redacted", Shape::Boolean),
    ("omitted_feature_indices", Shape::Array(&Shape::Integer)),
]);

pub const PEER_FEATURES: Binding = Binding::new(
    "session.peer.features",
    "Read advertised peer protocol and features for one live registry instance",
    "<CLAUDE_CONFIG_DIR>/sessions/*.json · peerProtocol, peerFeatures",
    &Implementation {
        id: "sessions-registry",
        mechanism: crate::core::Mechanism::Filesystem,
        custom: false,
        target: Target::Global(peer_features),
    },
)
.bind(Contract::read(
    "registry session peer-features",
    || vec![option("instance", "ID").required(true)],
    PEER_FEATURES_SHAPE,
));

fn peer_features_from_sessions(sessions: Vec<DiscoveredSession>, id: &str) -> Result<Value> {
    if id.trim().is_empty() || id.chars().any(char::is_control) {
        return Err("invalid --instance ID".into());
    }
    let row = sessions
        .into_iter()
        .find(|row| row.id == id)
        .ok_or("no matching live registry instance")?;
    if row.peer_protocol_invalid {
        return Err("invalid peerProtocol type in registry record".into());
    }
    if row.peer_features_invalid {
        return Err("invalid peerFeatures type in registry record".into());
    }
    Ok(json!({
        "id": row.id,
        "kind": row.kind,
        "protocol": row.peer_protocol,
        "features": row.peer_features,
        "redacted": !row.omitted_feature_indices.is_empty(),
        "omitted_feature_indices": row.omitted_feature_indices,
    }))
}

fn peer_features(args: &[String]) -> Result<Output> {
    let id = match args {
        [key, value] if key == "--instance" => value.as_str(),
        [arg] => arg
            .strip_prefix("--instance=")
            .ok_or("expected --instance ID")?,
        _ => return Err("expected --instance ID".into()),
    };
    if id.trim().is_empty() || id.chars().any(char::is_control) {
        return Err("invalid --instance ID".into());
    }
    let (sessions, _) = scan_registry(
        &resolve_sessions_dir()?,
        None,
        None,
        None,
        current_uid(),
        query_live_process,
    )?;
    peer_features_from_sessions(sessions, id).map(Output::Json)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct DiscoverArgs {
    project: Option<String>,
    socket: Option<String>,
}

fn parse_args(args: &[String]) -> Result<DiscoverArgs> {
    let mut parsed = DiscoverArgs::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(val) = arg.strip_prefix("--project=") {
            if parsed.project.is_some() {
                return Err("duplicate --project option".into());
            }
            parsed.project = Some(val.to_owned());
            i += 1;
        } else if arg == "--project" {
            if parsed.project.is_some() {
                return Err("duplicate --project option".into());
            }
            let val = args.get(i + 1).ok_or("missing value for --project")?;
            parsed.project = Some(val.to_owned());
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--socket=") {
            if parsed.socket.is_some() {
                return Err("duplicate --socket option".into());
            }
            parsed.socket = Some(val.to_owned());
            i += 1;
        } else if arg == "--socket" {
            if parsed.socket.is_some() {
                return Err("duplicate --socket option".into());
            }
            let val = args.get(i + 1).ok_or("missing value for --socket")?;
            parsed.socket = Some(val.to_owned());
            i += 2;
        } else {
            return Err(format!("unexpected argument: {arg}").into());
        }
    }
    Ok(parsed)
}

fn validate_project_dir(raw: &str) -> Result<PathBuf> {
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err("invalid --project directory".into());
    }
    let path = Path::new(raw)
        .canonicalize()
        .map_err(|_| "project directory does not exist")?;
    if !path.is_dir() {
        return Err("project path is not a directory".into());
    }
    Ok(path)
}

fn resolve_sessions_dir() -> Result<PathBuf> {
    if let Ok(config_dir) = std::env::var("CLAUDE_CONFIG_DIR")
        && !config_dir.trim().is_empty()
    {
        if config_dir.chars().any(char::is_control) {
            return Err("invalid CLAUDE_CONFIG_DIR".into());
        }
        return Ok(PathBuf::from(config_dir).join("sessions"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        if home.chars().any(char::is_control) {
            return Err("invalid HOME".into());
        }
        return Ok(PathBuf::from(home).join(".claude").join("sessions"));
    }
    Err("neither CLAUDE_CONFIG_DIR nor HOME is set".into())
}

fn current_uid() -> u32 {
    // SAFETY: geteuid has no arguments or preconditions.
    unsafe { libc::geteuid() }
}

fn expected_pid_domain() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcessIdentity {
    uid: u32,
    lstart: String,
    comm: String,
}

fn normalize_ws(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_ps_line(line: &str) -> Option<ProcessIdentity> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 7 {
        return None;
    }
    let uid = parts[0].parse::<u32>().ok()?;
    let lstart = parts[1..6].join(" ");
    let comm = parts[6..].join(" ");
    Some(ProcessIdentity { uid, lstart, comm })
}

fn query_live_process(pid: u64) -> Option<ProcessIdentity> {
    if pid == 0 || pid > i32::MAX as u64 {
        return None;
    }
    // SAFETY: kill with signal 0 only checks process existence/permission for a single PID.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc != 0 {
        return None;
    }
    let output = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "uid=,lstart=,comm="])
        .env("TZ", "UTC")
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    let line = stdout.lines().find(|l| !l.trim().is_empty())?;
    parse_ps_line(line)
}

fn is_claude_comm(comm: &str) -> bool {
    let trimmed = comm.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("claude ") {
        return true;
    }
    Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "claude")
}

fn parse_pid_filename(name: &str) -> Option<u64> {
    let stem = name.strip_suffix(".json")?;
    if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pid = stem.parse::<u64>().ok()?;
    (pid > 0).then_some(pid)
}

fn safe_identifier(value: &str) -> Option<String> {
    if value.is_empty()
        || value.len() > 256
        || value
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '/' || c == '\\')
    {
        return None;
    }
    Some(value.to_owned())
}

fn safe_token(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?.trim();
    if s.is_empty()
        || s.len() > 64
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return None;
    }
    Some(s.to_owned())
}

fn safe_feature_token(value: &Value) -> Option<String> {
    let tok = safe_token(Some(value))?;
    if tok.starts_with("sk-") {
        return None;
    }
    Some(tok)
}

fn parse_peer_protocol(value: Option<&Value>) -> (Option<u64>, bool) {
    match value {
        None | Some(Value::Null) => (None, false),
        Some(Value::Number(n)) => match n.as_u64() {
            Some(v) => (Some(v), false),
            None => (None, true),
        },
        Some(_) => (None, true),
    }
}

fn parse_peer_features(value: Option<&Value>) -> (Option<Vec<String>>, Vec<usize>, bool) {
    match value {
        None | Some(Value::Null) => (None, Vec::new(), false),
        Some(Value::Array(items)) => {
            let mut kept = Vec::with_capacity(items.len());
            let mut omitted = Vec::new();
            for (idx, item) in items.iter().enumerate() {
                if let Some(tok) = safe_feature_token(item) {
                    kept.push(tok);
                } else {
                    omitted.push(idx);
                }
            }
            (Some(kept), omitted, false)
        }
        Some(_) => (None, Vec::new(), true),
    }
}

fn sanitize_name(value: Option<&Value>) -> Option<String> {
    let raw = value?.as_str()?;
    let mut cleaned = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        cleaned.push(ch);
        if cleaned.chars().count() >= 128 {
            break;
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SocketTarget {
    canonical_path: String,
    pid: u64,
}

#[derive(Debug, Default)]
struct Skipped {
    stale: u64,
    invalid: u64,
    other_project: u64,
    other_kind: u64,
}

#[derive(Debug, Clone)]
struct DiscoveredSession {
    id: String,
    kind: String,
    session_id: String,
    pid: u64,
    cwd: String,
    name: Option<String>,
    status: Option<String>,
    version: Option<String>,
    entrypoint: Option<String>,
    started_at: Option<i64>,
    updated_at: Option<i64>,
    peer_protocol: Option<u64>,
    peer_protocol_invalid: bool,
    peer_features: Option<Vec<String>>,
    omitted_feature_indices: Vec<usize>,
    peer_features_invalid: bool,
    attachment_available: bool,
    attachment_reason: Option<&'static str>,
    attachment_socket: Option<String>,
}

impl DiscoveredSession {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "session_id": self.session_id,
            "pid": self.pid,
            "cwd": self.cwd,
            "kind": self.kind,
            "name": self.name,
            "status": self.status,
            "version": self.version,
            "entrypoint": self.entrypoint,
            "started_at": self.started_at,
            "updated_at": self.updated_at,
            "live": true,
            "attachment": {
                "available": self.attachment_available,
                "kind": "inspector",
                "reason": self.attachment_reason,
                "socket": self.attachment_socket,
            }
        })
    }
}

fn discover_in_dir(
    sessions_dir: &Path,
    project_filter: Option<&Path>,
    socket_target: Option<&SocketTarget>,
    expected_uid: u32,
    probe_process: impl FnMut(u64) -> Option<ProcessIdentity>,
) -> Result<Value> {
    let (sessions, skipped) = scan_registry(
        sessions_dir,
        project_filter,
        socket_target,
        Some("interactive"),
        expected_uid,
        probe_process,
    )?;
    Ok(json!({
        "project": project_filter.map(|p| p.to_string_lossy().into_owned()),
        "sessions": sessions.iter().map(DiscoveredSession::to_json).collect::<Vec<_>>(),
        "skipped": {
            "stale": skipped.stale,
            "invalid": skipped.invalid,
            "other_project": skipped.other_project,
            "other_kind": skipped.other_kind,
        }
    }))
}

fn scan_registry(
    sessions_dir: &Path,
    project_filter: Option<&Path>,
    socket_target: Option<&SocketTarget>,
    kind_filter: Option<&str>,
    expected_uid: u32,
    mut probe_process: impl FnMut(u64) -> Option<ProcessIdentity>,
) -> Result<(Vec<DiscoveredSession>, Skipped)> {
    let mut skipped = Skipped::default();
    let mut sessions = Vec::new();

    let dir_meta = match sessions_dir.symlink_metadata() {
        Ok(meta) => Some(meta),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(format!("cannot inspect sessions registry: {err}").into()),
    };

    if let Some(meta) = dir_meta {
        if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != expected_uid {
            return Err("sessions registry must be an owned directory".into());
        }

        let entries = fs::read_dir(sessions_dir)
            .map_err(|err| format!("cannot read sessions registry: {err}"))?;
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    skipped.invalid += 1;
                    continue;
                }
            };
            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            // Strictly ignore non-<pid>.json files (including sensitive *.key files).
            let Some(file_pid) = parse_pid_filename(name_str) else {
                continue;
            };
            let path = entry.path();
            let meta = match path.symlink_metadata() {
                Ok(meta) => meta,
                Err(_) => {
                    skipped.invalid += 1;
                    continue;
                }
            };
            if meta.file_type().is_symlink()
                || !meta.file_type().is_file()
                || meta.uid() != expected_uid
                || meta.len() > MAX_SESSION_FILE_BYTES
            {
                skipped.invalid += 1;
                continue;
            }
            let raw = match fs::read_to_string(&path) {
                Ok(raw) => raw,
                Err(_) => {
                    skipped.invalid += 1;
                    continue;
                }
            };
            let record: Value = match serde_json::from_str::<Value>(&raw) {
                Ok(val) if val.is_object() => val,
                _ => {
                    skipped.invalid += 1;
                    continue;
                }
            };
            let Some(pid) = record.get("pid").and_then(Value::as_u64) else {
                skipped.invalid += 1;
                continue;
            };
            if pid != file_pid {
                skipped.invalid += 1;
                continue;
            }
            let Some(kind) = safe_token(record.get("kind")) else {
                skipped.invalid += 1;
                continue;
            };
            if kind_filter.is_some_and(|expected| kind != expected) {
                skipped.other_kind += 1;
                continue;
            }
            let Some(session_id) = record
                .get("sessionId")
                .and_then(Value::as_str)
                .and_then(safe_identifier)
            else {
                skipped.invalid += 1;
                continue;
            };
            let Some(raw_cwd) = record.get("cwd").and_then(Value::as_str) else {
                skipped.invalid += 1;
                continue;
            };
            if raw_cwd.trim().is_empty() || raw_cwd.chars().any(char::is_control) {
                skipped.invalid += 1;
                continue;
            }
            if let Some(domain) = record.get("pidDomain") {
                match domain.as_str() {
                    Some(d) if d == expected_pid_domain() => {}
                    Some(_) => {
                        skipped.stale += 1;
                        continue;
                    }
                    None => {
                        skipped.invalid += 1;
                        continue;
                    }
                }
            }
            let Some(proc_start) = record.get("procStart").and_then(Value::as_str) else {
                skipped.invalid += 1;
                continue;
            };
            if proc_start.trim().is_empty() || proc_start.chars().any(char::is_control) {
                skipped.invalid += 1;
                continue;
            }

            // Live process identity check: fail closed on dead process, UID mismatch,
            // non-claude executable, or recycled PID (procStart mismatch).
            let Some(live) = probe_process(pid) else {
                skipped.stale += 1;
                continue;
            };
            if live.uid != expected_uid
                || !is_claude_comm(&live.comm)
                || normalize_ws(&live.lstart) != normalize_ws(proc_start)
            {
                skipped.stale += 1;
                continue;
            }

            let canonical_cwd = match Path::new(raw_cwd).canonicalize() {
                Ok(path) if path.is_dir() => path,
                _ => {
                    skipped.stale += 1;
                    continue;
                }
            };
            if let Some(filter) = project_filter
                && canonical_cwd != filter
            {
                skipped.other_project += 1;
                continue;
            }

            let (attachment_available, attachment_reason, attachment_socket) = match socket_target {
                Some(target) if target.pid == pid => {
                    (true, None, Some(target.canonical_path.clone()))
                }
                Some(_) => (false, Some("socket_belongs_to_other_instance"), None),
                None => (false, Some("inspector_not_activated_or_unspecified"), None),
            };

            let (peer_protocol, peer_protocol_invalid) =
                parse_peer_protocol(record.get("peerProtocol"));
            let (peer_features, omitted_feature_indices, peer_features_invalid) =
                parse_peer_features(record.get("peerFeatures"));

            sessions.push(DiscoveredSession {
                id: format!("{kind}:{pid}:{session_id}"),
                kind,
                session_id,
                pid,
                cwd: canonical_cwd.to_string_lossy().into_owned(),
                name: sanitize_name(record.get("name")),
                status: safe_token(record.get("status")),
                version: safe_token(record.get("version")),
                entrypoint: safe_token(record.get("entrypoint")),
                started_at: record.get("startedAt").and_then(Value::as_i64),
                updated_at: record.get("updatedAt").and_then(Value::as_i64),
                peer_protocol,
                peer_protocol_invalid,
                peer_features,
                omitted_feature_indices,
                peer_features_invalid,
                attachment_available,
                attachment_reason,
                attachment_socket,
            });
        }
    }

    sessions.sort_by(|a, b| {
        a.started_at
            .cmp(&b.started_at)
            .then_with(|| a.pid.cmp(&b.pid))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });

    Ok((sessions, skipped))
}

fn handle(args: &[String]) -> Result<Output> {
    let parsed = parse_args(args)?;
    let project_filter = parsed
        .project
        .as_deref()
        .map(validate_project_dir)
        .transpose()?;
    let socket_target = match parsed.socket.as_deref() {
        Some(raw_socket) => {
            if raw_socket.trim().is_empty() || raw_socket.chars().any(char::is_control) {
                return Err("invalid --socket path".into());
            }
            let (canonical_path, pid) = inspector::probe_identity(raw_socket)?;
            Some(SocketTarget {
                canonical_path: canonical_path.to_string_lossy().into_owned(),
                pid,
            })
        }
        None => None,
    };
    let sessions_dir = resolve_sessions_dir()?;
    let result = discover_in_dir(
        &sessions_dir,
        project_filter.as_deref(),
        socket_target.as_ref(),
        current_uid(),
        query_live_process,
    )?;
    Ok(Output::Json(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = PathBuf::from(format!(
                "/tmp/harnctl-cl-discover-{tag}-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_session(dir: &Path, pid: u64, value: Value) {
        fs::write(dir.join(format!("{pid}.json")), value.to_string()).unwrap();
    }

    #[test]
    fn parses_and_rejects_discover_args() {
        let parsed = parse_args(&[
            "--project".into(),
            "/tmp/a".into(),
            "--socket=/tmp/s.sock".into(),
        ])
        .unwrap();
        assert_eq!(
            parsed,
            DiscoverArgs {
                project: Some("/tmp/a".into()),
                socket: Some("/tmp/s.sock".into()),
            }
        );
        for bad in [
            vec!["--project".into()],
            vec!["--socket".into()],
            vec!["--unknown".into()],
            vec![
                "--project".into(),
                "/a".into(),
                "--project".into(),
                "/b".into(),
            ],
            vec!["--socket".into(), "/a".into(), "--socket=/b".into()],
        ] {
            assert!(parse_args(&bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn parses_ps_line_and_matches_claude_comm() {
        let info = parse_ps_line("  501 Sat Dec 19 21:11:58 2026     claude\n").unwrap();
        assert_eq!(info.uid, 501);
        assert_eq!(info.lstart, "Sat Dec 19 21:11:58 2026");
        assert_eq!(info.comm, "claude");
        assert!(is_claude_comm("claude"));
        assert!(is_claude_comm("claude bg-spare"));
        assert!(is_claude_comm("/opt/homebrew/bin/claude"));
        assert!(!is_claude_comm("claude-helper"));
        assert!(!is_claude_comm("sleep"));
    }

    #[test]
    fn peer_features_preserves_non_interactive_kinds_and_redacts_per_element() {
        let root = TempDir::new("peer-features");
        let sessions_dir = root.0.join("sessions");
        let proj = root.0.join("proj");
        fs::create_dir_all(&sessions_dir).unwrap();
        fs::create_dir_all(&proj).unwrap();

        let uid = current_uid();
        let start = "Sat Dec 19 21:11:58 2026";
        let domain = expected_pid_domain();

        // 1. Non-interactive bg record with mixed safe/unsafe/repeated peerFeatures.
        write_session(
            &sessions_dir,
            2001,
            json!({
                "pid": 2001,
                "sessionId": "aaaaaaaa-1111-4111-8111-111111111111",
                "cwd": proj,
                "procStart": start,
                "kind": "bg",
                "pidDomain": domain,
                "peerProtocol": 1,
                "peerFeatures": [
                    "notify_idle",
                    "https://secret.corp/endpoint",
                    "notify_idle",
                    "sk-ant-secret",
                    42,
                    "artifact_yield"
                ]
            }),
        );
        // 2. Interactive record with null peerFeatures.
        write_session(
            &sessions_dir,
            2002,
            json!({
                "pid": 2002,
                "sessionId": "bbbbbbbb-2222-4222-8222-222222222222",
                "cwd": proj,
                "procStart": start,
                "kind": "interactive",
                "pidDomain": domain,
                "peerProtocol": 2,
                "peerFeatures": null
            }),
        );
        // 3. Record with malformed peerFeatures type fails closed when queried.
        write_session(
            &sessions_dir,
            2003,
            json!({
                "pid": 2003,
                "sessionId": "cccccccc-3333-4333-8333-333333333333",
                "cwd": proj,
                "procStart": start,
                "kind": "bg",
                "pidDomain": domain,
                "peerProtocol": 1,
                "peerFeatures": "not-an-array"
            }),
        );
        // 4. Record with malformed peerProtocol type fails closed when queried.
        write_session(
            &sessions_dir,
            2004,
            json!({
                "pid": 2004,
                "sessionId": "dddddddd-4444-4444-8444-444444444444",
                "cwd": proj,
                "procStart": start,
                "kind": "bg",
                "pidDomain": domain,
                "peerProtocol": "1",
                "peerFeatures": ["notify_idle"]
            }),
        );

        let mut procs = BTreeMap::new();
        for (pid, comm) in [
            (2001, "claude bg-spare"),
            (2002, "claude"),
            (2003, "claude bg-spare"),
            (2004, "claude bg-spare"),
        ] {
            procs.insert(
                pid,
                ProcessIdentity {
                    uid,
                    lstart: start.into(),
                    comm: comm.into(),
                },
            );
        }

        // discover_in_dir still filters to interactive only.
        let disc = discover_in_dir(&sessions_dir, Some(&proj), None, uid, |pid| {
            procs.get(&pid).cloned()
        })
        .unwrap();
        assert_eq!(disc["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(disc["sessions"][0]["pid"], 2002);
        assert_eq!(disc["skipped"]["other_kind"], 3);

        let (all_sessions, _) =
            scan_registry(&sessions_dir, None, None, None, uid, |pid| {
                procs.get(&pid).cloned()
            })
            .unwrap();
        let res_bg = peer_features_from_sessions(
            all_sessions.clone(),
            "bg:2001:aaaaaaaa-1111-4111-8111-111111111111",
        )
        .unwrap();
        assert!(PEER_FEATURES_SHAPE.accepts(&res_bg));
        assert_eq!(
            res_bg,
            json!({
                "id": "bg:2001:aaaaaaaa-1111-4111-8111-111111111111",
                "kind": "bg",
                "protocol": 1,
                "features": ["notify_idle", "notify_idle", "artifact_yield"],
                "redacted": true,
                "omitted_feature_indices": [1, 3, 4],
            })
        );
        let serialized = res_bg.to_string();
        assert!(!serialized.contains("secret.corp"));
        assert!(!serialized.contains("sk-ant-secret"));

        let res_null = peer_features_from_sessions(
            all_sessions.clone(),
            "interactive:2002:bbbbbbbb-2222-4222-8222-222222222222",
        )
        .unwrap();
        assert_eq!(
            res_null,
            json!({
                "id": "interactive:2002:bbbbbbbb-2222-4222-8222-222222222222",
                "kind": "interactive",
                "protocol": 2,
                "features": null,
                "redacted": false,
                "omitted_feature_indices": [],
            })
        );

        assert!(
            peer_features_from_sessions(
                all_sessions.clone(),
                "bg:2003:cccccccc-3333-4333-8333-333333333333",
            )
            .is_err()
        );
        assert!(
            peer_features_from_sessions(
                all_sessions,
                "bg:2004:dddddddd-4444-4444-8444-444444444444",
            )
            .is_err()
        );
    }

    #[test]
    fn exact_project_filter_live_identity_sanitization_and_attachment() {
        let root = TempDir::new("unit");
        let sessions_dir = root.0.join("sessions");
        let proj_a = root.0.join("proj-a");
        let proj_a_sub = proj_a.join("sub");
        let proj_b = root.0.join("proj-b");
        fs::create_dir_all(&sessions_dir).unwrap();
        fs::create_dir_all(&proj_a_sub).unwrap();
        fs::create_dir_all(&proj_b).unwrap();

        let uid = current_uid();
        let start = "Sat Dec 19 21:11:58 2026";
        let domain = expected_pid_domain();

        // 1. Live interactive session in proj-a (with secrets & control chars that must be sanitized)
        write_session(
            &sessions_dir,
            1001,
            json!({
                "pid": 1001,
                "sessionId": "11111111-1111-4111-8111-111111111111",
                "cwd": proj_a,
                "startedAt": 1797714611000i64,
                "updatedAt": 1797714612000i64,
                "procStart": start,
                "version": "2.1.332",
                "kind": "interactive",
                "entrypoint": "cli",
                "pidDomain": domain,
                "name": "proj-a\x1b[31m-live\n",
                "status": "idle",
                "messagingSocketPath": "/tmp/cc-socks/1001.sock",
                "peerToken": "super-secret-token"
            }),
        );
        // Sensitive .key file must be completely ignored.
        fs::write(
            sessions_dir.join("1001.deadbeef.key"),
            r#"{"peerToken":"must-never-appear"}"#,
        )
        .unwrap();

        // 2. Live interactive session in proj-a/sub (must NOT match --project proj-a)
        write_session(
            &sessions_dir,
            1002,
            json!({
                "pid": 1002,
                "sessionId": "22222222-2222-4222-8222-222222222222",
                "cwd": proj_a_sub,
                "startedAt": 1797714613000i64,
                "procStart": start,
                "kind": "interactive",
                "pidDomain": domain
            }),
        );

        // 3. Dead / stale session
        write_session(
            &sessions_dir,
            1003,
            json!({
                "pid": 1003,
                "sessionId": "33333333-3333-4333-8333-333333333333",
                "cwd": proj_a,
                "procStart": start,
                "kind": "interactive",
                "pidDomain": domain
            }),
        );

        // 4. Recycled PID (different procStart)
        write_session(
            &sessions_dir,
            1004,
            json!({
                "pid": 1004,
                "sessionId": "44444444-4444-4444-8444-444444444444",
                "cwd": proj_a,
                "procStart": "Sat Dec 19 20:00:00 2026",
                "kind": "interactive",
                "pidDomain": domain
            }),
        );

        // 5. Recycled PID (different executable)
        write_session(
            &sessions_dir,
            1005,
            json!({
                "pid": 1005,
                "sessionId": "55555555-5555-4555-8555-555555555555",
                "cwd": proj_a,
                "procStart": start,
                "kind": "interactive",
                "pidDomain": domain
            }),
        );

        // 6. Non-interactive kind (background) must not overlap
        write_session(
            &sessions_dir,
            1006,
            json!({
                "pid": 1006,
                "sessionId": "66666666-6666-4666-8666-666666666666",
                "cwd": proj_a,
                "procStart": start,
                "kind": "background",
                "pidDomain": domain
            }),
        );

        // 7. Mismatched filename vs JSON pid -> invalid
        write_session(
            &sessions_dir,
            1007,
            json!({
                "pid": 9999,
                "sessionId": "77777777-7777-4777-8777-777777777777",
                "cwd": proj_a,
                "procStart": start,
                "kind": "interactive",
                "pidDomain": domain
            }),
        );

        // 8. Symlink session file -> invalid
        let outside = root.0.join("outside.json");
        fs::write(
            &outside,
            json!({
                "pid": 1008,
                "sessionId": "88888888-8888-4888-8888-888888888888",
                "cwd": proj_a,
                "procStart": start,
                "kind": "interactive",
                "pidDomain": domain
            })
            .to_string(),
        )
        .unwrap();
        symlink(&outside, sessions_dir.join("1008.json")).unwrap();

        let mut procs = BTreeMap::new();
        procs.insert(
            1001,
            ProcessIdentity {
                uid,
                lstart: start.into(),
                comm: "claude".into(),
            },
        );
        procs.insert(
            1002,
            ProcessIdentity {
                uid,
                lstart: start.into(),
                comm: "/opt/homebrew/bin/claude".into(),
            },
        );
        procs.insert(
            1004,
            ProcessIdentity {
                uid,
                lstart: start.into(),
                comm: "claude".into(),
            },
        );
        procs.insert(
            1005,
            ProcessIdentity {
                uid,
                lstart: start.into(),
                comm: "python3".into(),
            },
        );
        procs.insert(
            1008,
            ProcessIdentity {
                uid,
                lstart: start.into(),
                comm: "claude".into(),
            },
        );

        // Without --socket, filtered to proj_a
        let out = discover_in_dir(&sessions_dir, Some(&proj_a), None, uid, |pid| {
            procs.get(&pid).cloned()
        })
        .unwrap();
        assert!(DISCOVER_SHAPE.accepts(&out));
        let serialized = out.to_string();
        assert!(!serialized.contains("super-secret-token"));
        assert!(!serialized.contains("must-never-appear"));
        assert!(!serialized.contains("messagingSocketPath"));
        assert!(!serialized.contains("/tmp/cc-socks/"));

        assert_eq!(out["project"], proj_a.to_string_lossy().as_ref());
        let list = out["sessions"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["pid"], 1001);
        assert_eq!(
            list[0]["id"],
            "interactive:1001:11111111-1111-4111-8111-111111111111"
        );
        assert_eq!(list[0]["name"], "proj-a-live");
        assert_eq!(list[0]["live"], true);
        assert_eq!(list[0]["attachment"]["available"], false);
        assert_eq!(
            list[0]["attachment"]["reason"],
            "inspector_not_activated_or_unspecified"
        );
        assert!(list[0]["attachment"]["socket"].is_null());
        assert_eq!(out["skipped"]["stale"], 3);
        assert_eq!(out["skipped"]["invalid"], 2);
        assert_eq!(out["skipped"]["other_project"], 1);
        assert_eq!(out["skipped"]["other_kind"], 1);

        // With --socket matching PID 1001
        let matching_sock = SocketTarget {
            canonical_path: "/tmp/private/live.sock".into(),
            pid: 1001,
        };
        let attached = discover_in_dir(
            &sessions_dir,
            Some(&proj_a),
            Some(&matching_sock),
            uid,
            |pid| procs.get(&pid).cloned(),
        )
        .unwrap();
        assert_eq!(attached["sessions"][0]["attachment"]["available"], true);
        assert!(attached["sessions"][0]["attachment"]["reason"].is_null());
        assert_eq!(
            attached["sessions"][0]["attachment"]["socket"],
            "/tmp/private/live.sock"
        );

        // With --socket belonging to another PID (1002)
        let other_sock = SocketTarget {
            canonical_path: "/tmp/private/other.sock".into(),
            pid: 1002,
        };
        let mismatched = discover_in_dir(
            &sessions_dir,
            Some(&proj_a),
            Some(&other_sock),
            uid,
            |pid| procs.get(&pid).cloned(),
        )
        .unwrap();
        assert_eq!(mismatched["sessions"][0]["attachment"]["available"], false);
        assert_eq!(
            mismatched["sessions"][0]["attachment"]["reason"],
            "socket_belongs_to_other_instance"
        );
        assert!(mismatched["sessions"][0]["attachment"]["socket"].is_null());

        // Missing sessions directory returns empty list cleanly
        let missing = root.0.join("no-sessions-yet");
        let empty = discover_in_dir(&missing, Some(&proj_b), None, uid, |_| None).unwrap();
        assert_eq!(empty["sessions"], json!([]));
        assert_eq!(empty["skipped"]["stale"], 0);
    }

    #[test]
    fn fails_closed_on_symlinked_sessions_dir() {
        let root = TempDir::new("symlink-dir");
        let real_dir = root.0.join("real");
        let link_dir = root.0.join("link");
        fs::create_dir_all(&real_dir).unwrap();
        symlink(&real_dir, &link_dir).unwrap();
        let err = discover_in_dir(&link_dir, None, None, current_uid(), |_| None).unwrap_err();
        assert!(err.to_string().contains("owned directory"));
    }
}
