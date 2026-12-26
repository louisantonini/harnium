use crate::*;
use std::io::Write;
use std::os::unix::net::UnixStream;
mod diagnostics;
mod service;
use service::Service;

const HELP: &str = "harnium COMMAND

  --version             Show this executable’s version and source revision
  whoami                Identify this Harnium session
  list                  List live sessions from inside Harnium
  operator help         List workspace controls for the Operator
  status [--json]       Show builds, host status and active session counts
  access [--json]       Show SSH connection details and local port 22 status
  doctor                Check host, harnctl and optional harness versions
  install [--no-service] Install this build and its sibling harnctl for this account
  update DIRECTORY      Stage harnium-host and harnctl from a local release directory
  update --activate [ID] Switch to the staged pair and restart a running service
  rollback [ID]         Switch back to the previous pair and restart a running service
  start                 Start the installed user service
  stop                  Stop the service until started again or next login
  restart               Reopen saved conversations, the Operator and fresh shells
  uninstall             Remove service and binaries, keeping workspace data
  serve                 Run the host in the foreground
  connect               Bridge SSH standard input and output to the host

Run service commands outside Harnium. Stopping loses drafts, shell state and active turns.
Only update --activate applies a staged update. SSH settings are never changed.";

fn snapshot(folder: &Path) -> Result<Option<(u32, Value)>> {
    let path = match fs::read_to_string(folder.join("desktop")) {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let path = Path::new(path.trim());
    ensure!(path.parent() == Some(folder), "invalid host socket");
    let pid = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("s-"))
        .context("invalid socket name")?
        .parse()?;
    let socket = match UnixStream::connect(path) {
        Ok(socket) => socket,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    socket.set_read_timeout(Some(Duration::from_secs(4)))?;
    let (_, state) = transport::handshake(socket)?;
    Ok(Some((pid, state)))
}

fn active(state: &Value) -> impl Iterator<Item = &Value> {
    state["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["exit"].is_null())
}
fn operator_session(state: &Value) -> Option<&Value> {
    let live = &state["role"]["live"];
    (live.is_object() && live["exit"].is_null()).then_some(live)
}
fn conversation(tab: &Value) -> &str {
    tab["conversation"]
        .as_str()
        .unwrap_or_else(|| text(tab, "resume"))
}

fn preflight(folder: &Path, state: &Value) -> Result<()> {
    let disk: Value = serde_json::from_slice(&fs::read(folder.join("workspace-4787.json"))?)?;
    let rows = disk["sessions"]
        .as_array()
        .context("missing saved sessions")?;
    ensure!(
        rows.iter().filter(|r| r["exit"].is_null()).count() == active(state).count(),
        "saved workspace differs from live sessions"
    );
    for tab in active(state) {
        let row = rows
            .iter()
            .find(|r| r["id"] == tab["id"] && r["exit"].is_null())
            .context("session missing from saved workspace")?;
        ensure!(
            row["launch"]["kind"] == tab["kind"]
                && (tab["kind"] == "zsh"
                    || (valid_id(conversation(tab))
                        && row["launch"]["resume"] == conversation(tab))),
            "session {} has no matching saved conversation",
            tab["id"]
        );
    }
    if let Some(live) = operator_session(state) {
        ensure!(
            live["replacing"] != true,
            "Operator change already in progress"
        );
        let saved: Value = serde_json::from_slice(&fs::read(folder.join("operator-4787.json"))?)?;
        ensure!(
            valid_id(conversation(live))
                && saved == state["role"]["saved"]
                && saved["resume"] == conversation(live)
                && saved["kind"] == live["kind"]
                && saved["cwd"] == live["cwd"]
                && [("launchModel", "model"), ("launchEffort", "effort")]
                    .iter()
                    .all(|&(key, field)| live.get(key).is_none()
                        || text(live, key) == text(&saved, field)),
            "Operator has no matching saved conversation"
        );
    }
    Ok(())
}

fn verify(folder: &Path, before: &Value) -> Result<()> {
    if operator_session(before).is_some() {
        let mut req = before["role"]["saved"].clone();
        req["op"] = json!("operator");
        req["action"] = json!("start");
        let socket = UnixStream::connect(fs::read_to_string(folder.join("desktop"))?.trim())?;
        socket.set_read_timeout(Some(Duration::from_secs(8)))?;
        let (mut reader, _) = transport::handshake(socket)?;
        writeln!(reader.get_mut(), "{req}")?;
        for _ in 0..32 {
            let response: Value = serde_json::from_str(&transport::line(&mut reader, 4 << 20)?)?;
            ensure!(
                response["error"].is_null(),
                "Operator resume failed: {}",
                response["error"]
            );
            if operator_session(&response).is_some() {
                break;
            }
        }
    }
    thread::sleep(Duration::from_secs(2));
    let (_, after) = snapshot(folder)?.context("host exited after startup")?;
    for old in active(before) {
        ensure!(
            active(&after).any(|new| new["id"] == old["id"]
                && new["kind"] == old["kind"]
                && conversation(new) == conversation(old)),
            "could not reopen session {}",
            old["id"]
        );
    }
    if let Some(old) = operator_session(before) {
        ensure!(
            operator_session(&after).is_some_and(
                |new| new["kind"] == old["kind"] && conversation(new) == conversation(old)
            ),
            "Operator did not resume"
        );
    }
    println!(
        "Verified {} reopened sessions{}",
        active(before).count(),
        if operator_session(before).is_some() {
            " and Operator"
        } else {
            ""
        }
    );
    Ok(())
}

pub fn run(folder: &Path, args: &[String]) -> Result<()> {
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    match args.as_slice() {
        [] | ["help" | "--help" | "-h"] => println!("{HELP}"),
        ["--protocol-version"] => println!("{}", transport::PROTOCOL_VERSION),
        ["--version"] => println!("harnium {}", host_build()),
        ["--probe-client", name] => {
            let client = harnium::harnesses::HARNESSES
                .iter()
                .find(|h| h.name == *name)
                .context("unknown harness")?;
            let report = match client.compatible_version() {
                Ok(version) => format!("{version} compatible"),
                Err(error) => error.to_string(),
            };
            println!("{}", json!(report));
        }
        ["status", "--json"] => println!("{}", Service::new(folder)?.update_status()?),
        ["status"] => {
            diagnostics::status(folder)?;
        }
        ["access"] | ["access", "--json"] => diagnostics::access(args.len() == 2)?,
        ["doctor"] => diagnostics::doctor(folder)?,
        ["install"]
        | ["install", "--no-service"]
        | ["update", "--activate", _]
        | ["rollback", _]
        | ["update", _]
        | ["rollback" | "uninstall" | "start" | "stop" | "restart"] => {
            let service = Service::new(folder)?;
            transport::private(folder)?;
            let lock = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(folder.join("manage.lock"))?;
            lock.try_lock()
                .context("another management command is running")?;
            match args.as_slice() {
                ["install", ..] => service.install(
                    env::current_exe()?.canonicalize()?.parent().unwrap(),
                    args.len() == 1,
                    false,
                )?,
                ["update", "--activate", ..] | ["rollback", ..] => {
                    ensure!(
                        env::var("TERM_PROGRAM").as_deref() != Ok("harnium")
                            && env::var_os("HARNIUM_SESSION_ID").is_none(),
                        "activate updates outside Harnium"
                    );
                    let rollback = args[0] == "rollback";
                    service.switch(rollback, args.get(if rollback { 1 } else { 2 }).copied())?;
                }
                ["update", dir] => service.install(Path::new(dir), false, true)?,
                ["start"] => service.start()?,
                [action] => {
                    ensure!(
                        env::var("TERM_PROGRAM").as_deref() != Ok("harnium"),
                        "run {action} outside Harnium"
                    );
                    let before = snapshot(folder)?;
                    if *action == "restart"
                        && let Some((_, state)) = &before
                    {
                        preflight(folder, state)?
                    }
                    service.stop(before.as_ref().map(|(pid, _)| *pid))?;
                    if *action == "restart" {
                        service.start()?;
                        if let Some((_, state)) = before {
                            verify(folder, &state)?
                        }
                    } else if *action == "uninstall" {
                        service.uninstall()?
                    }
                }
                _ => unreachable!(),
            }
        }
        _ => bail!("invalid arguments. Run harnium --help"),
    }
    Ok(())
}

#[test]
fn operator_preflight_rejects_stale_launch_or_replacement() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let folder = dir.path();
    fs::write(folder.join("workspace-4787.json"), r#"{"sessions":[]}"#)?;
    let saved = json!({"kind":"codex","cwd":"/tmp","resume":uuid(),"model":"m","effort":"high"});
    fs::write(folder.join("operator-4787.json"), saved.to_string())?;
    let mut state = json!({"tabs":[], "role":{"live":saved, "saved":saved}});
    preflight(folder, &state)?;
    state["role"]["live"]["launchModel"] = json!("m");
    state["role"]["live"]["launchEffort"] = json!("high");
    preflight(folder, &state)?;
    for (field, value) in [
        ("kind", json!("claude")),
        ("cwd", json!("/")),
        ("launchModel", json!("other")),
        ("launchEffort", json!("low")),
        ("replacing", json!(true)),
    ] {
        let mut changed = state.clone();
        changed["role"]["live"][field] = value;
        assert!(preflight(folder, &changed).is_err(), "{field}");
    }
    Ok(())
}
