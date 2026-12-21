//! Read-only same-user discovery of running Codex CLI and App Server daemon instances (`0.179.0`).
//!
//! Uses bounded `lsof` and `ps` queries scoped by explicit selectors (`--project`, `--codex-home`,
//! `--socket`, or `--pid`) so unrelated system processes are never scanned. Emits only safe process
//! metadata (never raw command lines, prompts, credentials, or environment variables) and
//! distinguishes attachability by verifying local App Server Unix control sockets read-only.

use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::TARGET;
use crate::harnesses::codex::interfaces::daemon::{
    Config as DaemonConfig, DaemonClient, Error as DaemonError, ServerRequestPolicy,
    validate_socket_path,
};
use clap::{Arg, ArgMatches};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const DAEMON_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

const INTERNAL_HELPER_FLAGS: &[&str] = &[
    "--codex-run-as-sandbox-launcher",
    "--codex-run-as-apply-patch",
    "--codex-run-as-exec-helper",
    "--codex-run-as-fs-helper",
];

const TOP_LEVEL_VALUE_FLAGS: &[&str] = &[
    "-c",
    "--config",
    "--enable",
    "--disable",
    "--remote",
    "--remote-auth-token-env",
    "--env",
    "-i",
    "--image",
    "-m",
    "--model",
    "--local-provider",
    "-p",
    "--profile",
    "-s",
    "--sandbox",
    "-C",
    "--cd",
    "--add-dir",
    "-a",
    "--ask-for-approval",
];

const APP_SERVER_VALUE_FLAGS: &[&str] = &[
    "-c",
    "--config",
    "--log-dir",
    "--enable",
    "--disable",
    "--startup-client-info",
    "--cloud-skills-snapshot",
    "--code-mode-host",
    "--listen",
    "--ws-auth",
    "--ws-token-file",
    "--ws-token-sha256",
    "--ws-shared-secret-file",
    "--ws-issuer",
    "--ws-audience",
    "--ws-max-clock-skew-seconds",
];

const NULLABLE_STRING: Shape = Shape::Nullable(&Shape::String);
const INSTANCE_SHAPE: Shape = Shape::Object(&[
    ("pid", Shape::Integer),
    ("kind", Shape::String),
    ("project", NULLABLE_STRING),
    ("terminal", NULLABLE_STRING),
    ("codex_home", NULLABLE_STRING),
    ("socket", NULLABLE_STRING),
    ("attachable", Shape::Boolean),
    ("attach_reason", Shape::String),
]);
const RESPONSE_SHAPE: Shape = Shape::Object(&[("instances", Shape::Array(&INSTANCE_SHAPE))]);

fn arguments() -> Vec<Arg> {
    vec![
        option("project", "DIR")
            .required_unless_any_args(["codex-home", "socket", "pid"])
            .help("Filter to Codex CLI or daemon instances whose cwd matches this project directory (at least one selector required)"),
        option("codex-home", "DIR")
            .required_unless_any_args(["project", "socket", "pid"])
            .conflicts_with("socket")
            .help("Filter to instances using this CODEX_HOME directory (conflicts with --socket; at least one selector required)"),
        option("socket", "PATH")
            .required_unless_any_args(["project", "codex-home", "pid"])
            .help("Filter to daemon instances listening on this Unix socket path (at least one selector required)"),
        option("pid", "PID")
            .required_unless_any_args(["project", "codex-home", "socket"])
            .help("Inspect a single Codex process by numeric OS PID (at least one selector required)"),
    ]
}

pub const LIST: Binding = Binding::new(
    "instance.process.list",
    "List running same-user Codex CLI and daemon process instances matching explicit selectors",
    "local same-user lsof/ps process inspection + App Server daemon control socket handshake · cli/src/main.rs#MultitoolCli · app-server-transport/src/transport/mod.rs#app_server_control_socket_path",
    &Implementation {
        id: "local-process",
        mechanism: crate::core::Mechanism::ProcessInspection,
        custom: true,
        target: Target::Library(discover),
    },
)
.bind(Contract::read("process instance list", arguments, RESPONSE_SHAPE));

pub const BINDINGS: &[Binding] = &[LIST];

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProcessKind {
    Cli,
    Exec,
    AppServer,
    Daemon { listen_unix: Option<String> },
}

impl ProcessKind {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Exec => "exec",
            Self::AppServer => "app-server",
            Self::Daemon { .. } => "daemon",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PsMetadata {
    uid: u32,
    terminal: Option<String>,
    comm: String,
}

enum SocketLookup {
    Missing,
    Found {
        advertised_path: PathBuf,
        connect_path: PathBuf,
    },
}

struct Selectors {
    project: Option<PathBuf>,
    codex_home: Option<PathBuf>,
    socket: Option<String>,
    pid: Option<u32>,
}

fn current_euid() -> u32 {
    // SAFETY: `geteuid` has no arguments or preconditions.
    unsafe { libc::geteuid() }
}

fn validate_non_empty_path(raw: &str, label: &str) -> Result<()> {
    if raw.trim().is_empty() || raw.contains('\0') || raw.chars().any(char::is_control) {
        return Err(format!("invalid {label}").into());
    }
    Ok(())
}

fn parse_pid(raw: &str) -> Result<u32> {
    if raw.is_empty() || raw.starts_with('0') || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid --pid".into());
    }
    let pid = raw.parse::<i32>().map_err(|_| "invalid --pid")?;
    if pid <= 1 {
        return Err("invalid --pid".into());
    }
    Ok(pid as u32)
}

fn parse_selectors(matches: &ArgMatches) -> Result<Selectors> {
    let project = match matches.get_one::<String>("project") {
        None => None,
        Some(raw) => {
            validate_non_empty_path(raw, "--project")?;
            let path = Path::new(raw).canonicalize()?;
            if !path.is_dir() {
                return Err("--project is not a directory".into());
            }
            Some(path)
        }
    };

    let codex_home = match matches.get_one::<String>("codex-home") {
        None => None,
        Some(raw) => {
            validate_non_empty_path(raw, "--codex-home")?;
            let path = Path::new(raw).canonicalize()?;
            if !path.is_dir() {
                return Err("--codex-home is not a directory".into());
            }
            let control_dir = path.join("app-server-control");
            if let Ok(meta) = fs::symlink_metadata(&control_dir)
                && (meta.file_type().is_symlink() || !meta.is_dir())
            {
                return Err("expected a real app-server-control directory".into());
            }
            Some(path)
        }
    };

    let socket = match matches.get_one::<String>("socket") {
        None => None,
        Some(raw) => {
            validate_non_empty_path(raw, "--socket")?;
            if raw.contains("://") {
                return Err("expected a local Unix socket filesystem path, not a URI".into());
            }
            Some(raw.clone())
        }
    };

    let pid = matches
        .get_one::<String>("pid")
        .map(|raw| parse_pid(raw))
        .transpose()?;

    if project.is_none() && codex_home.is_none() && socket.is_none() && pid.is_none() {
        return Err(
            "expected at least one selector (--project, --codex-home, --socket, or --pid)".into(),
        );
    }

    Ok(Selectors {
        project,
        codex_home,
        socket,
        pid,
    })
}

fn lookup_target_socket(raw_socket: &str) -> Result<SocketLookup> {
    match validate_socket_path(raw_socket) {
        Ok(validated) => Ok(SocketLookup::Found {
            advertised_path: validated.advertised_path,
            connect_path: validated.connect_path,
        }),
        Err(DaemonError::InvalidSocket(msg))
            if msg.starts_with("daemon socket does not exist:") =>
        {
            Ok(SocketLookup::Missing)
        }
        Err(DaemonError::InvalidSocket(msg))
            if msg.starts_with("socket parent directory is unavailable") =>
        {
            Ok(SocketLookup::Missing)
        }
        Err(DaemonError::InvalidSocket(msg))
            if msg.contains("daemon socket symlink target does not exist") =>
        {
            Ok(SocketLookup::Missing)
        }
        Err(err) => Err(err.into()),
    }
}

fn run_lsof(args: &[&str], path_arg: &Path, context: &str) -> Result<String> {
    let out = Command::new("/usr/sbin/lsof")
        .args(args)
        .arg(path_arg)
        .output()?;
    if !out.status.success()
        && !(out.status.code() == Some(1) && out.stdout.is_empty() && out.stderr.is_empty())
    {
        let err = String::from_utf8_lossy(&out.stderr);
        let detail = err.trim();
        if detail.is_empty() {
            return Err(format!("could not enumerate {context}").into());
        }
        return Err(format!("could not enumerate {context}: {detail}").into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn parse_lsof_pids_for_path(stdout: &str, expected_path: Option<&Path>) -> BTreeSet<u32> {
    let mut pids = BTreeSet::new();
    let mut current_pid: Option<u32> = None;
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            current_pid = rest.parse::<u32>().ok();
            if expected_path.is_none()
                && let Some(pid) = current_pid
            {
                pids.insert(pid);
            }
        } else if let (Some(pid), Some(name)) = (current_pid, line.strip_prefix('n'))
            && let Some(expected) = expected_path
            && Path::new(name) == expected
        {
            pids.insert(pid);
        }
    }
    pids
}

fn candidate_pids_by_project(uid_str: &str, project: &Path) -> Result<BTreeSet<u32>> {
    let stdout = run_lsof(
        &[
            "-nP", "-a", "-u", uid_str, "-d", "cwd", "-c", "codex", "-Fpcn",
        ],
        project,
        "Codex project processes",
    )?;
    Ok(parse_lsof_pids_for_path(&stdout, Some(project)))
}

fn candidate_pids_by_socket(
    uid_str: &str,
    connect_path: &Path,
    advertised_path: &Path,
) -> Result<BTreeSet<u32>> {
    let stdout = run_lsof(
        &["-nP", "-a", "-u", uid_str, "-c", "codex", "-Fpcn"],
        connect_path,
        "Codex daemon socket processes",
    )?;
    let mut pids = parse_lsof_pids_for_path(&stdout, None);
    if pids.is_empty() && advertised_path != connect_path {
        let fallback = run_lsof(
            &["-nP", "-a", "-u", uid_str, "-c", "codex", "-Fpcn"],
            advertised_path,
            "Codex daemon socket processes",
        )?;
        pids = parse_lsof_pids_for_path(&fallback, None);
    }
    Ok(pids)
}

fn parse_ps_metadata(line: &str) -> Option<PsMetadata> {
    let mut parts = line.split_whitespace();
    let uid = parts.next()?.parse::<u32>().ok()?;
    let raw_tty = parts.next()?;
    let terminal = if raw_tty == "??" || raw_tty == "-" || !raw_tty.starts_with("tty") {
        None
    } else {
        Some(raw_tty.to_owned())
    };
    let comm = parts.collect::<Vec<_>>().join(" ");
    if comm.is_empty() {
        return None;
    }
    Some(PsMetadata {
        uid,
        terminal,
        comm,
    })
}

fn is_codex_executable(comm: &str) -> bool {
    matches!(
        Path::new(comm).file_name().and_then(|s| s.to_str()),
        Some("codex")
    )
}

fn query_ps_metadata(pid: u32) -> Result<Option<PsMetadata>> {
    let pid_str = pid.to_string();
    let out = Command::new("/bin/ps")
        .args(["-p", &pid_str, "-o", "uid=,tty=,comm="])
        .output()?;
    if !out.status.success() {
        return Ok(None);
    }
    let text = std::str::from_utf8(&out.stdout)?;
    Ok(parse_ps_metadata(text))
}

fn query_ps_args(pid: u32) -> Result<Option<String>> {
    let pid_str = pid.to_string();
    let out = Command::new("/bin/ps")
        .args(["-p", &pid_str, "-o", "args="])
        .output()?;
    if !out.status.success() {
        return Ok(None);
    }
    Ok(Some(std::str::from_utf8(&out.stdout)?.trim().to_owned()))
}

fn query_pid_cwd(uid_str: &str, pid: u32) -> Result<Option<PathBuf>> {
    let pid_str = pid.to_string();
    let out = Command::new("/usr/sbin/lsof")
        .args([
            "-nP", "-a", "-u", uid_str, "-p", &pid_str, "-d", "cwd", "-Fn",
        ])
        .output()?;
    if !out.status.success() {
        return Ok(None);
    }
    let text = std::str::from_utf8(&out.stdout)?;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix('n')
            && path.starts_with('/')
        {
            return Ok(Some(PathBuf::from(path)));
        }
    }
    Ok(None)
}

fn query_pid_unix_sockets(uid_str: &str, pid: u32) -> Result<Vec<PathBuf>> {
    let pid_str = pid.to_string();
    let out = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-u", uid_str, "-p", &pid_str, "-U", "-Fn"])
        .output()?;
    if !out.status.success() {
        return Ok(Vec::new());
    }
    let text = std::str::from_utf8(&out.stdout)?;
    let mut paths = Vec::new();
    for line in text.lines() {
        if let Some(path) = line.strip_prefix('n')
            && path.starts_with('/')
        {
            paths.push(PathBuf::from(path));
        }
    }
    Ok(paths)
}

fn skip_flag_value(token: &str, value_flags: &[&str]) -> bool {
    value_flags.contains(&token)
}

fn classify_codex_args(args: &str, comm: &str) -> Option<ProcessKind> {
    let remainder = args
        .strip_prefix(comm)
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        .map(str::trim_start);
    let tokens: Vec<&str> = match remainder {
        Some(rest) => rest.split_whitespace().collect(),
        None => args.split_whitespace().skip(1).collect(),
    };

    if tokens.iter().any(|tok| INTERNAL_HELPER_FLAGS.contains(tok)) {
        return None;
    }

    let mut idx = 0usize;
    let mut subcommand: Option<&str> = None;
    while idx < tokens.len() {
        let tok = tokens[idx];
        if tok == "--" {
            break;
        }
        if tok.starts_with('-') {
            if !tok.contains('=') && skip_flag_value(tok, TOP_LEVEL_VALUE_FLAGS) {
                idx += 2;
                continue;
            }
            idx += 1;
            continue;
        }
        subcommand = Some(tok);
        idx += 1;
        break;
    }

    match subcommand {
        Some("exec" | "e" | "review") => Some(ProcessKind::Exec),
        Some("app-server") => {
            let mut stdio = false;
            let mut listen_url: Option<&str> = None;
            while idx < tokens.len() {
                let tok = tokens[idx];
                if tok == "--stdio" {
                    stdio = true;
                    idx += 1;
                    continue;
                }
                if let Some(val) = tok.strip_prefix("--listen=") {
                    listen_url = Some(val);
                    idx += 1;
                    continue;
                }
                if tok == "--listen" {
                    if let Some(val) = tokens.get(idx + 1) {
                        listen_url = Some(val);
                        idx += 2;
                    } else {
                        idx += 1;
                    }
                    continue;
                }
                if tok.starts_with('-') {
                    if !tok.contains('=') && skip_flag_value(tok, APP_SERVER_VALUE_FLAGS) {
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                    continue;
                }
                if tok == "daemon" && tokens.get(idx + 1) == Some(&"pid-update-loop") {
                    return None;
                }
                return Some(ProcessKind::Cli);
            }
            if stdio {
                return Some(ProcessKind::AppServer);
            }
            match listen_url {
                Some(url) if url.starts_with("unix://") => {
                    let path = url.strip_prefix("unix://").unwrap_or("");
                    let listen_unix = (!path.is_empty()).then(|| path.to_owned());
                    Some(ProcessKind::Daemon { listen_unix })
                }
                _ => Some(ProcessKind::AppServer),
            }
        }
        _ => Some(ProcessKind::Cli),
    }
}

enum SocketCandidate {
    None,
    Probe(PathBuf),
    Unavailable(Option<PathBuf>),
}

fn canonicalize_socket_for_compare(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?.canonicalize().ok()?;
    let name = path.file_name()?;
    Some(parent.join(name))
}

fn pid_holds_socket(
    uid_str: &str,
    pid: u32,
    advertised_path: &Path,
    connect_path: &Path,
) -> Result<bool> {
    let sockets = query_pid_unix_sockets(uid_str, pid)?;
    let expected_connect = canonicalize_socket_for_compare(connect_path);
    let expected_advertised = canonicalize_socket_for_compare(advertised_path);
    Ok(sockets.into_iter().any(|sock| {
        if sock == connect_path || sock == advertised_path {
            return true;
        }
        let norm = canonicalize_socket_for_compare(&sock);
        norm.is_some() && (norm == expected_connect || norm == expected_advertised)
    }))
}

fn resolve_daemon_socket_candidate(
    kind: &ProcessKind,
    explicit_socket: Option<&Path>,
    uid_str: &str,
    pid: u32,
    cwd: Option<&Path>,
) -> Result<SocketCandidate> {
    if let Some(path) = explicit_socket {
        return Ok(SocketCandidate::Probe(path.to_path_buf()));
    }
    let ProcessKind::Daemon { listen_unix } = kind else {
        return Ok(SocketCandidate::None);
    };
    if let Some(raw_path) = listen_unix {
        let candidate = if Path::new(raw_path).is_absolute() {
            PathBuf::from(raw_path)
        } else if let Some(dir) = cwd {
            dir.join(raw_path)
        } else {
            return Ok(SocketCandidate::Unavailable(None));
        };
        return match lookup_target_socket(&candidate.to_string_lossy()) {
            Ok(SocketLookup::Found {
                advertised_path,
                connect_path,
            }) => {
                if pid_holds_socket(uid_str, pid, &advertised_path, &connect_path)? {
                    Ok(SocketCandidate::Probe(advertised_path))
                } else {
                    Ok(SocketCandidate::Unavailable(None))
                }
            }
            Ok(SocketLookup::Missing) | Err(_) => {
                Ok(SocketCandidate::Unavailable(Some(candidate)))
            }
        };
    }
    let candidates = query_pid_unix_sockets(uid_str, pid)?;
    // lsof reports the physical socket behind the advertised control symlink.
    let directory = PathBuf::from(format!("/private/tmp/codex-daemon-{uid_str}"));
    let mut matched = BTreeSet::new();
    for path in candidates {
        let physical = path.parent() == Some(directory.as_path())
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.len() == 64 && n.bytes().all(|b| b.is_ascii_hexdigit()));
        if (physical || path.ends_with("app-server-control/app-server-control.sock"))
            && validate_socket_path(&path.to_string_lossy()).is_ok()
        {
            matched.insert(path);
        }
    }
    match matched.len() {
        0 => Ok(SocketCandidate::None),
        1 => Ok(SocketCandidate::Probe(matched.into_iter().next().unwrap())),
        _ => Ok(SocketCandidate::Unavailable(None)),
    }
}

fn probe_daemon_socket(
    socket_path: &Path,
    expected_codex_home: Option<&Path>,
) -> Result<(Option<String>, Option<String>, bool, &'static str)> {
    let raw = socket_path.to_string_lossy();
    let cfg = DaemonConfig {
        timeout: DAEMON_PROBE_TIMEOUT,
        expected_revision: Some(TARGET.to_string()),
        server_request_policy: ServerRequestPolicy::PassiveAbort,
        ..Default::default()
    };

    match DaemonClient::connect(&raw, cfg) {
        Ok(client) => {
            let init = client.initialize_response().clone();
            let advertised = client.socket_path().display().to_string();
            client.close();
            if let Some(home) = expected_codex_home
                && Path::new(&init.codex_home).canonicalize()? != home
            {
                return Err("daemon identity does not match --codex-home".into());
            }
            Ok((
                Some(advertised),
                Some(init.codex_home),
                true,
                "control_socket_ready",
            ))
        }
        Err(DaemonError::UnsupportedRevision { .. } | DaemonError::WebSocket(_)) => Ok((
            Some(raw.into_owned()),
            None,
            false,
            "control_socket_incompatible",
        )),
        Err(_) => Ok((
            Some(raw.into_owned()),
            None,
            false,
            "control_socket_unavailable",
        )),
    }
}

fn discover(matches: &ArgMatches) -> Result<Output> {
    if !cfg!(target_os = "macos") {
        return Err("Codex process instance discovery currently requires macOS".into());
    }

    let selectors = parse_selectors(matches)?;
    let uid = current_euid();
    let uid_str = uid.to_string();

    let explicit_socket = match (&selectors.codex_home, &selectors.socket) {
        (Some(home), None) => Some(home.join("app-server-control/app-server-control.sock")),
        (None, Some(raw)) => Some(PathBuf::from(raw)),
        (None, None) => None,
        (Some(_), Some(_)) => {
            return Err("--codex-home conflicts with --socket".into());
        }
    };

    let (pids, explicit_advertised_socket, filtered_by_project) =
        match (&explicit_socket, selectors.pid) {
            (Some(target_sock), maybe_pid) => {
                let raw = target_sock.to_string_lossy();
                match lookup_target_socket(&raw)? {
                    SocketLookup::Missing => (BTreeSet::new(), None, false),
                    SocketLookup::Found {
                        advertised_path,
                        connect_path,
                    } => {
                        let mut pids =
                            candidate_pids_by_socket(&uid_str, &connect_path, &advertised_path)?;
                        if let Some(target_pid) = maybe_pid {
                            pids.retain(|&p| p == target_pid);
                        }
                        (pids, Some(advertised_path), false)
                    }
                }
            }
            (None, Some(target_pid)) => (BTreeSet::from([target_pid]), None, false),
            (None, None) => {
                let project = selectors
                    .project
                    .as_ref()
                    .ok_or("missing --project selector")?;
                (candidate_pids_by_project(&uid_str, project)?, None, true)
            }
        };

    let mut instances = Vec::new();
    for pid in pids {
        let Some(meta) = query_ps_metadata(pid)? else {
            continue;
        };
        if meta.uid != uid || !is_codex_executable(&meta.comm) {
            continue;
        }
        let Some(raw_args) = query_ps_args(pid)? else {
            continue;
        };
        let Some(kind) = classify_codex_args(&raw_args, &meta.comm) else {
            continue;
        };

        let cwd = if filtered_by_project {
            selectors.project.clone()
        } else {
            let actual = query_pid_cwd(&uid_str, pid)?;
            if let Some(expected) = &selectors.project
                && actual.as_deref() != Some(expected.as_path())
            {
                continue;
            }
            actual
        };

        let (socket, codex_home, attachable, attach_reason) = match resolve_daemon_socket_candidate(
            &kind,
            explicit_advertised_socket.as_deref(),
            &uid_str,
            pid,
            cwd.as_deref(),
        )? {
            SocketCandidate::Probe(sock_path) if matches!(kind, ProcessKind::Daemon { .. }) => {
                probe_daemon_socket(&sock_path, selectors.codex_home.as_deref())?
            }
            SocketCandidate::Probe(sock_path) => (
                Some(sock_path.display().to_string()),
                None,
                false,
                "control_socket_incompatible",
            ),
            SocketCandidate::Unavailable(sock_path) => (
                sock_path.map(|p| p.display().to_string()),
                None,
                false,
                "control_socket_unavailable",
            ),
            SocketCandidate::None => (None, None, false, "no_control_socket"),
        };

        instances.push(json!({
            "pid": pid,
            "kind": kind.as_str(),
            "project": cwd.map(|p| p.display().to_string()),
            "terminal": meta.terminal,
            "codex_home": codex_home,
            "socket": socket,
            "attachable": attachable,
            "attach_reason": attach_reason,
        }));
    }

    Ok(Output::Json(json!({ "instances": instances })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<clap::ArgMatches> {
        Ok(LIST.contract.unwrap().parser().try_get_matches_from(
            std::iter::once("process instance list").chain(args.iter().copied()),
        )?)
    }

    #[test]
    fn contract_requires_explicit_selector_and_validates_conflicts() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--project", "/tmp"]).is_ok());
        assert!(parse(&["--codex-home", "/tmp"]).is_ok());
        assert!(parse(&["--socket", "/tmp/daemon.sock"]).is_ok());
        assert!(parse(&["--pid", "1234"]).is_ok());
        assert!(parse(&["--project", "/tmp", "--codex-home", "/tmp"]).is_ok());
        assert!(parse(&["--project", "/tmp", "--socket", "/tmp/daemon.sock"]).is_ok());
        assert!(parse(&["--pid", "1234", "--project", "/tmp"]).is_ok());
        assert!(parse(&["--pid", "1234", "--codex-home", "/tmp"]).is_ok());
        assert!(parse(&["--pid", "1234", "--socket", "/tmp/daemon.sock"]).is_ok());
        assert!(parse(&["--codex-home", "/tmp", "--socket", "/tmp/daemon.sock"]).is_err());
        assert!(
            parse(&[
                "--pid",
                "1234",
                "--codex-home",
                "/tmp",
                "--socket",
                "/tmp/daemon.sock"
            ])
            .is_err()
        );

        let bad_uri = parse(&["--socket", "unix:///tmp/daemon.sock"]).unwrap();
        assert!(parse_selectors(&bad_uri).is_err());

        let empty_project = parse(&["--project", ""]).unwrap();
        assert!(parse_selectors(&empty_project).is_err());

        for bad in [
            "",
            "0",
            "1",
            "-1",
            "+123",
            "0123",
            " 123",
            "123 ",
            "abc",
            "2147483648",
        ] {
            assert!(parse_pid(bad).is_err(), "expected {bad:?} to fail");
            let parsed = parse(&[&format!("--pid={bad}")]).unwrap();
            assert!(parse_selectors(&parsed).is_err(), "expected {bad:?} to fail");
        }
        assert!(parse(&["--pid", "-1"]).is_err());
        assert_eq!(parse_pid("2").unwrap(), 2);
        assert_eq!(parse_pid("12345").unwrap(), 12345);
        assert_eq!(parse_pid("2147483647").unwrap(), 2_147_483_647);
    }

    #[test]
    fn excludes_daemon_maintenance_only_in_subcommand_position() {
        for args in [
            "codex app-server daemon pid-update-loop",
            "codex -m example app-server daemon pid-update-loop",
        ] {
            assert_eq!(classify_codex_args(args, "codex"), None);
        }
        for args in [
            "codex app-server daemon status",
            "codex -- app-server daemon pid-update-loop",
            "codex explain app-server daemon pid-update-loop",
        ] {
            assert_eq!(classify_codex_args(args, "codex"), Some(ProcessKind::Cli));
        }
    }

    #[test]
    fn classifies_codex_process_kinds_and_excludes_helpers() {
        let bin = "/Users/example/.local/bin/codex";
        assert_eq!(classify_codex_args(bin, bin), Some(ProcessKind::Cli));
        assert_eq!(
            classify_codex_args(
                "/Users/example/.local/bin/codex -m gpt-5 -s read-only --no-alt-screen resume abc",
                bin
            ),
            Some(ProcessKind::Cli)
        );
        assert_eq!(
            classify_codex_args("codex exec -m gpt-5 secret prompt", "codex"),
            Some(ProcessKind::Exec)
        );
        assert_eq!(
            classify_codex_args("codex e secret prompt", "codex"),
            Some(ProcessKind::Exec)
        );
        assert_eq!(
            classify_codex_args("codex review --uncommitted", "codex"),
            Some(ProcessKind::Exec)
        );
        assert_eq!(
            classify_codex_args("codex app-server --stdio", "codex"),
            Some(ProcessKind::AppServer)
        );
        assert_eq!(
            classify_codex_args("codex app-server --listen ws://127.0.0.1:8080", "codex"),
            Some(ProcessKind::AppServer)
        );
        assert_eq!(
            classify_codex_args("codex app-server --listen unix:///tmp/cxd.sock", "codex"),
            Some(ProcessKind::Daemon {
                listen_unix: Some("/tmp/cxd.sock".to_string())
            })
        );
        assert_eq!(
            classify_codex_args("codex app-server --listen=unix://", "codex"),
            Some(ProcessKind::Daemon { listen_unix: None })
        );
        assert_eq!(
            classify_codex_args("codex --codex-run-as-sandbox-launcher", "codex"),
            None
        );
    }

    #[test]
    fn parses_lsof_and_ps_metadata() {
        let lsof = "p123\nccodex\nfcwd\nn/tmp/proj\np456\nccodex\nfcwd\nn/tmp/other\n";
        let pids = parse_lsof_pids_for_path(lsof, Some(Path::new("/tmp/proj")));
        assert_eq!(pids, BTreeSet::from([123]));

        let meta = parse_ps_metadata("  501 ttys012  /Users/example/.local/bin/codex").unwrap();
        assert_eq!(meta.uid, 501);
        assert_eq!(meta.terminal.as_deref(), Some("ttys012"));
        assert!(is_codex_executable(&meta.comm));

        let detached = parse_ps_metadata("  501 ??       /Users/example/.local/bin/codex").unwrap();
        assert_eq!(detached.terminal, None);
    }

    #[test]
    fn response_shape_accepts_expected_and_rejects_malformed() {
        let valid = json!({
            "instances": [
                {
                    "pid": 1234,
                    "kind": "cli",
                    "project": "/tmp/proj",
                    "terminal": "ttys001",
                    "codex_home": null,
                    "socket": null,
                    "attachable": false,
                    "attach_reason": "no_control_socket"
                },
                {
                    "pid": 5678,
                    "kind": "daemon",
                    "project": "/tmp/proj",
                    "terminal": null,
                    "codex_home": "/tmp/codex_home",
                    "socket": "/tmp/codex_home/app-server-control/app-server-control.sock",
                    "attachable": true,
                    "attach_reason": "control_socket_ready"
                }
            ]
        });
        assert!(RESPONSE_SHAPE.accepts(&valid));

        let missing_attachable = json!({
            "instances": [{
                "pid": 1234,
                "kind": "cli",
                "project": null,
                "terminal": null,
                "codex_home": null,
                "socket": null,
                "attach_reason": "no_control_socket"
            }]
        });
        assert!(!RESPONSE_SHAPE.accepts(&missing_attachable));
    }
}
