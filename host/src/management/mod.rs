use crate::*;
use std::io::{BufReader, Write};
use std::os::unix::net::UnixStream;
mod diagnostics;
mod service;
use service::Service;

const HELP: &str = "harnium COMMAND

  status                Show the local host and active sessions
  access                Show connection addresses and check local SSH port 22
  doctor                Check host, harnctl and optional harness versions
  install [--no-service] Install this build and its sibling harnctl for this account
  update DIRECTORY      Stage harnium-host and harnctl from a local release directory
  start                 Start the installed user service
  stop                  Stop the service until started again or next login
  restart               Reopen saved conversations, the Supervisor and fresh shells
  uninstall             Remove service and binaries, keeping workspace data
  serve                 Run the host in the foreground
  connect               Bridge SSH standard input and output to the host

Run service commands outside Harnium. Stopping loses drafts, shell state and active turns.
Updates take effect on restart. SSH settings are never changed.";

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
    let state: Value =
        serde_json::from_str(&transport::line(&mut BufReader::new(socket), 4 << 20)?)?;
    ensure!(state["tabs"].is_array(), "invalid host response");
    Ok(Some((pid, state)))
}

fn active(state: &Value) -> impl Iterator<Item = &Value> {
    state["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["exit"].is_null())
}
fn supervisor(state: &Value) -> Option<&Value> {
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
    if let Some(live) = supervisor(state) {
        let saved: Value = serde_json::from_slice(&fs::read(folder.join("supervisor-4787.json"))?)?;
        ensure!(
            valid_id(conversation(live))
                && saved == state["role"]["saved"]
                && saved["resume"] == conversation(live),
            "Supervisor has no matching saved conversation"
        );
    }
    Ok(())
}

fn verify(folder: &Path, before: &Value) -> Result<()> {
    if supervisor(before).is_some() {
        let mut req = before["role"]["saved"].clone();
        req["op"] = json!("supervisor");
        req["action"] = json!("start");
        let mut socket = UnixStream::connect(fs::read_to_string(folder.join("desktop"))?.trim())?;
        socket.set_read_timeout(Some(Duration::from_secs(8)))?;
        writeln!(socket, "{req}")?;
        let mut reader = BufReader::new(socket);
        for _ in 0..32 {
            let response: Value = serde_json::from_str(&transport::line(&mut reader, 4 << 20)?)?;
            ensure!(
                response["error"].is_null(),
                "Supervisor resume failed: {}",
                response["error"]
            );
            if supervisor(&response).is_some() {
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
    if let Some(old) = supervisor(before) {
        ensure!(
            supervisor(&after).is_some_and(|new| conversation(new) == conversation(old)),
            "Supervisor did not resume"
        );
    }
    println!(
        "Verified {} reopened sessions{}",
        active(before).count(),
        if supervisor(before).is_some() {
            " and Supervisor"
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
        ["--version"] => println!("harnium {}", env!("CARGO_PKG_VERSION")),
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
        ["status"] => {
            diagnostics::status(folder)?;
        }
        ["access"] => diagnostics::access()?,
        ["doctor"] => diagnostics::doctor(folder)?,
        ["install"]
        | ["install", "--no-service"]
        | ["update", _]
        | ["uninstall" | "start" | "stop" | "restart"] => {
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
