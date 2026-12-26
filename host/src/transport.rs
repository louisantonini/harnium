use crate::*;
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::Shutdown,
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    sync::{
        atomic::AtomicUsize,
        mpsc::{Sender, channel},
    },
};

pub const PROTOCOL_VERSION: u64 = 1;

pub fn private(dir: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let m = fs::symlink_metadata(dir)?;
    ensure!(
        m.is_dir() && m.uid() == unsafe { libc::getuid() } && m.mode() & 0o077 == 0,
        "unsafe host directory"
    );
    Ok(())
}
pub fn save(path: &Path, data: &str) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    writeln!(tmp, "{data}")?;
    tmp.persist(path)?;
    Ok(())
}
pub(crate) fn line(input: &mut impl BufRead, limit: u64) -> Result<String> {
    let mut s = String::new();
    input.take(limit + 1).read_line(&mut s)?;
    ensure!(s.pop() == Some('\n'), "missing or oversized record");
    Ok(s)
}
// SSH runs this command as the host account with no PTY.
pub fn connect(folder: &Path) -> Result<()> {
    private(folder)?;
    let path = fs::read_to_string(folder.join("desktop")).context("Harnium host is not running")?;
    let path = Path::new(path.trim());
    ensure!(
        path.parent() == Some(folder)
            && path
                .file_name()
                .unwrap_or_default()
                .as_encoded_bytes()
                .starts_with(b"s-"),
        "invalid host socket"
    );
    let mut socket = UnixStream::connect(path)?;
    socket.write_all(b"{\"op\":\"remote\"}\n")?;
    let mut writer = socket.try_clone()?;
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut writer);
        let _ = writer.shutdown(Shutdown::Write);
    });
    io::copy(&mut socket, &mut io::stdout().lock())?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Access {
    Local,
    Remote,
}
pub struct Peer {
    pub access: Access,
    pub tab: String,
    pub panel: String,
    pub observe: bool,
    pub tasks: HashMap<String, Arc<AtomicBool>>,
    output: Sender<String>,
    stop: Box<dyn Fn() + Send>,
    queued: Arc<AtomicUsize>,
}
// PTY read boundaries are arbitrary. Charge a minimum per record to bound
// allocation overhead without disconnecting on a burst of tiny writes.
const QUEUE_LIMIT: usize = 4_000_000;
fn charge(text: &str) -> usize {
    text.len().max(128)
}

impl Peer {
    pub fn send(&self, m: &Value) {
        let mut text = m.to_string();
        text.push('\n');
        if self.queued.fetch_add(charge(&text), Ordering::Relaxed) > QUEUE_LIMIT
            || self.output.send(text).is_err()
        {
            (self.stop)()
        }
    }
    pub fn cancel(&mut self, key: &str) {
        if let Some(token) = self.tasks.remove(key) {
            token.store(true, Ordering::Relaxed)
        }
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        for (_, token) in self.tasks.drain() {
            token.store(true, Ordering::Relaxed)
        }
        (self.stop)()
    }
}
fn serve(
    mut input: impl BufRead,
    mut output: impl Write + Send + 'static,
    stop: impl Fn() + Send + 'static,
    mut access: Access,
    tx: Bus,
) -> Result<()> {
    let mut hello: Value = serde_json::from_str(&line(&mut input, 1024 * 1024)?)?;
    if hello["op"] == "remote" {
        access = Access::Remote;
        hello = serde_json::from_str(&line(&mut input, 1024 * 1024)?)?;
    }
    if hello["op"] != "hello" || hello["protocolVersion"] != PROTOCOL_VERSION {
        writeln!(
            output,
            "{}",
            json!({"protocolVersion": PROTOCOL_VERSION, "error": format!("Incompatible Harnium client. Host requires protocol {PROTOCOL_VERSION}.")})
        )?;
        return Ok(());
    }
    let id = Uuid::new_v4();
    let (send, recv) = channel::<String>();
    let queued = Arc::new(AtomicUsize::new(0));
    let counter = queued.clone();
    thread::spawn(move || {
        for s in recv {
            if output.write_all(s.as_bytes()).is_err() {
                break;
            }
            counter.fetch_sub(charge(&s), Ordering::Relaxed);
        }
    });
    let peer = Peer {
        access,
        tab: String::new(),
        panel: String::new(),
        observe: false,
        tasks: HashMap::new(),
        queued,
        output: send,
        stop: Box::new(stop),
    };
    if tx.send(Event::Join(id, peer)).is_err() {
        return Ok(());
    }
    while let Ok(s) = line(&mut input, 1024 * 1024) {
        let Ok(m) = serde_json::from_str::<Value>(&s) else {
            break;
        };
        if tx.send(Event::Request(id, m)).is_err() {
            break;
        }
    }
    let _ = tx.send(Event::Leave(id));
    Ok(())
}
pub fn listen(path: &Path, tx: Bus) -> Result<()> {
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let tx = tx.clone();
            thread::spawn(move || -> Result<()> {
                let close = socket.try_clone()?;
                serve(
                    BufReader::new(socket.try_clone()?),
                    socket,
                    move || {
                        let _ = close.shutdown(Shutdown::Both);
                    },
                    Access::Local,
                    tx,
                )
            });
        }
    });
    Ok(())
}
fn hello() -> Value {
    json!({"op":"hello","protocolVersion":PROTOCOL_VERSION})
}

pub fn handshake(mut socket: UnixStream) -> Result<(BufReader<UnixStream>, Value)> {
    writeln!(socket, "{}", hello())?;
    let mut reader = BufReader::new(socket);
    let initial: Value = serde_json::from_str(&line(&mut reader, 8_000_000)?)?;
    ensure!(
        initial["protocolVersion"] == PROTOCOL_VERSION && initial["tabs"].is_array(),
        "Incompatible Harnium host. Expected protocol {PROTOCOL_VERSION}."
    );
    Ok((reader, initial))
}

pub fn discover(action: &str) -> Result<()> {
    let id = env::var("HARNIUM_SESSION_ID").context("Run this command inside a Harnium session")?;
    let socket =
        UnixStream::connect(env::var_os("HARNIUM_WORKSPACE").context("Missing Harnium workspace")?)
            .context("Harnium workspace is no longer available")?;
    socket.set_read_timeout(Some(Duration::from_secs(4)))?;
    let (_, state) = handshake(socket)?;
    let result = discovery(&state, &id, action)?;
    println!("{result}");
    Ok(())
}

fn discovery(state: &Value, id: &str, action: &str) -> Result<Value> {
    let layout = state["layout"]
        .as_array()
        .context("Missing workspace layout")?;
    let mut sessions = Vec::new();
    for tab in state["tabs"]
        .as_array()
        .context("Missing sessions")?
        .iter()
        .chain(state["role"].get("live"))
        .filter(|t| t["id"].is_string() && t["exit"].is_null() && t["unavailable"].is_null())
    {
        let is_operator = tab["number"] == 0;
        let name = if is_operator {
            Some("Operator")
        } else {
            layout
                .iter()
                .find(|item| item["id"] == tab["id"])
                .and_then(|item| item["name"].as_str())
        };
        let activity = &tab["activity"];
        sessions.push(json!({
            "id": tab["id"], "name": name, "number": tab["number"], "kind": tab["kind"],
            "operator": is_operator, "launchDirectory": tab["cwd"], "directory": activity["directory"],
            "working": activity["working"], "waiting": activity["waiting"]
        }));
    }
    let current = sessions
        .iter()
        .find(|s| s["id"] == id)
        .context("This Harnium session is no longer active")?;
    Ok(if action == "whoami" {
        json!({"host":state["host"],"build":state["build"],"protocolVersion":state["protocolVersion"], "session":current})
    } else {
        json!({"host":state["host"],"build":state["build"],"protocolVersion":state["protocolVersion"], "current":id, "sessions":sessions})
    })
}

pub fn operator(args: &[String]) -> Result<()> {
    let (session, args) = if args.first().is_some_and(|s| s == "--session") {
        let id = args.get(1).context("missing Operator session ID")?;
        ensure!(valid_id(id), "invalid Operator session ID");
        (Some(id), &args[2..])
    } else {
        (None, args)
    };
    let action = args.first().map(String::as_str).unwrap_or("help");
    if matches!(action, "help" | "--help" | "-h") {
        println!(
            "harnium operator [--session SESSION_ID] COMMAND

  guide                             Show this build’s features, harness requirements and limits
  list                              Show sessions and ordered layout
  rename ITEM NAME                  Rename a session or group
  group PARENT NAME [ITEM]          Create a group and optionally move ITEM into it
  move ITEM PARENT [BEFORE]         Append or insert before a sibling (also reorders)
  ungroup GROUP                     Promote children in place and remove the group
  read TERMINAL_ID                  Read recent terminal output
  input TERMINAL_ID                 Send stdin to the terminal
  launch HARNESS DIRECTORY [UUID]   Start or resume a conversation
  close TERMINAL_ID                 End a terminal
  saved HARNESS [CURSOR]            List saved conversations
  history HARNESS UUID DIRECTORY    Preview a conversation

Use IDs from list.layout for ITEM, GROUP and BEFORE. PARENT is a group ID or root.
Quote names containing spaces. UUID is a saved conversation ID."
        );
        return Ok(());
    }
    if action == "guide" {
        ensure!(args.len() == 1, "usage: harnium operator guide");
        println!("Harnium Host {} · protocol {PROTOCOL_VERSION}", host_build());
        for client in harnium::harnesses::HARNESSES {
            println!("{}  {}", client.name, client.version_requirement);
        }
        print!("{}", include_str!("operator-guide.txt"));
        return Ok(());
    }
    let socket = UnixStream::connect(env::var("HARNIUM_SOCKET")?)?;
    socket.set_read_timeout(Some(Duration::from_secs(40)))?;
    let (mut reader, _) = handshake(socket)?;
    let mut rest = args.get(2..).unwrap_or_default().to_vec();
    if action == "input" {
        ensure!(rest.is_empty(), "supply input on stdin");
        rest.push(io::read_to_string(io::stdin())?)
    }
    writeln!(
        reader.get_mut(),
        "{}",
        json!({"op":"operator","supervisor":session,"action":action,"id":args.get(1),"args":rest})
    )?;
    loop {
        let v: Value = serde_json::from_str(&line(&mut reader, 8_000_000)?)?;
        if let Some(e) = v["error"].as_str() {
            bail!("{e}")
        }
        if let Some(r) = v.get("result") {
            println!("{r}");
            return Ok(());
        }
    }
}

#[test]
fn stalled_client_handles_fragmented_redraw_and_bounds_backlog() {
    let (tx, rx) = sync_channel(2);
    let (reader, writer) = UnixStream::pair().unwrap();
    let stopped = Arc::new(AtomicBool::new(false));
    let flag = stopped.clone();
    serve(
        io::Cursor::new(format!("{}\n", hello())),
        writer,
        move || flag.store(true, Ordering::Relaxed),
        Access::Remote,
        tx,
    )
    .unwrap();
    let Event::Join(_, peer) = rx.recv().unwrap() else {
        panic!()
    };
    let record = json!({"data": "x".repeat(1024)});
    for _ in 0..2048 {
        peer.send(&record);
    }
    assert!(!stopped.load(Ordering::Relaxed));
    for _ in 0..4096 {
        peer.send(&record);
        if stopped.load(Ordering::Relaxed) {
            break;
        }
    }
    assert!(stopped.load(Ordering::Relaxed));
    drop(reader);
}
