mod activity;
mod guide;
mod history;
mod launch;
mod layout;
mod management;
mod program_status;
mod pty;
mod screen;
mod tailscale;
mod transport;
mod workspace;

use anyhow::{Context, Result, anyhow, bail, ensure};
use screen::{Screen, Size};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};
use transport::{Access, Peer};
use uuid::Uuid;
fn uuid() -> String {
    Uuid::new_v4().to_string()
}
fn valid_id(id: &str) -> bool {
    id.len() == 36 && Uuid::parse_str(id).is_ok()
}
fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn home() -> Result<PathBuf> {
    Ok(PathBuf::from(env::var_os("HOME").context("missing HOME")?).canonicalize()?)
}
fn local_root() -> Result<PathBuf> {
    env::var_os("HARNIUM_APP_DIR")
        .map(PathBuf::from)
        .map_or_else(home, Ok)
}

type Bus = SyncSender<Event>;
enum Event {
    Join(Uuid, Peer),
    Leave(Uuid),
    Request(Uuid, Value),
    Output(String, Vec<u8>),
    Exit(String, i32),
    Status(String, Value),
    AssistantMessage(String, Option<String>),
    Stop,
    Reply(Uuid, Arc<AtomicBool>, Value),
}
struct Tab {
    launch: Value,
    info: Value,
    pty: Option<pty::Pty>,
    screen: Screen,
    sizes: Vec<(Uuid, Size)>,
    dirty: bool,
    messages: Option<SyncSender<String>>,
    reported_model: bool,
    reported_used: bool,
}
impl Tab {
    fn fit(&mut self) {
        if let Some((_, size)) = self.sizes.last()
            && self.screen.size != *size
            && let Some(proc) = &self.pty
            && proc.resize(*size).is_ok()
        {
            self.screen.resize(*size)
        }
    }
    fn release(&mut self, client: Uuid) {
        self.sizes.retain(|(id, _)| *id != client);
        self.fit()
    }
    fn active(&self) -> bool {
        self.pty.is_some()
    }
    fn role(&self) -> bool {
        self.info["number"] == 0
    }
}
struct Host {
    workspace: Option<workspace::Store>,
    tx: Bus,
    clients: HashMap<Uuid, Peer>,
    tabs: BTreeMap<String, Tab>,
    serial: u64,
    layout: layout::Layout,
    socket: PathBuf,
    store: PathBuf,
    saved: Value,
    replacement: Option<(Uuid, Value)>,
    shells: Vec<String>,
    hostname: String,
    build: Value,
}
impl Host {
    fn visible(&self) -> Vec<&Value> {
        let mut tabs: Vec<_> = self
            .tabs
            .values()
            .filter(|t| !t.role())
            .map(|t| &t.info)
            .collect();
        tabs.sort_by_key(|v| v["number"].as_u64());
        tabs
    }
    fn operator_tab(&self) -> Option<&Tab> {
        self.tabs.values().find(|t| t.role())
    }
    fn list(&self, show: Option<(Uuid, &str)>) {
        let mut m = json!({"protocolVersion":transport::PROTOCOL_VERSION,"tabs":self.visible(),"layout":self.layout.0,"shells":self.shells,"host":self.hostname,"build":self.build});
        let role = json!({"canReplace":true,"live":self.operator_tab().map(|t|&t.info),"saved":self.saved,"startsTurn":[]});
        for (id, peer) in &self.clients {
            m["role"] = role.clone();
            m["reveal"] = json!(
                show.filter(|(target, _)| target == id)
                    .map(|(_, key)| key)
                    .filter(|s| !s.is_empty())
            );
            peer.send(&m)
        }
    }
    fn close(&mut self, key: &str) {
        self.tabs.remove(key);
        self.layout.remove(key);
        for peer in self.clients.values_mut() {
            if peer.tab == key {
                peer.tab.clear()
            }
            if peer.panel == key {
                peer.panel.clear()
            }
        }
        self.list(None);
    }
    fn attach(&mut self, client: Uuid, key: &str) -> Result<()> {
        let target = self.tabs.get(key).context("Session ended")?;
        let peer = self.clients.get_mut(&client).unwrap();
        let slot = if target.role() {
            &mut peer.panel
        } else {
            &mut peer.tab
        };
        if *slot != key {
            if let Some(old) = self.tabs.get_mut(slot) {
                old.release(client)
            }
            *slot = key.to_owned();
        }
        let screen = &self.tabs[key].screen;
        peer.send(&json!({"selected":key,"cols":screen.size.0,"rows":screen.size.1,"snapshot":screen.snapshot()}));
        Ok(())
    }
    fn create(&mut self, m: &Value, role: bool) -> Result<String> {
        self.launch_tab(m, role, None)
    }
    fn launch_tab(
        &mut self,
        m: &Value,
        role: bool,
        restored: Option<(&str, u64)>,
    ) -> Result<String> {
        let parent = text(m, "parent");
        self.layout.check(parent)?;
        let kind = text(m, "kind");
        let resume = text(m, "resume");
        if role {
            ensure!(kind != "zsh", "Choose an agent harness")
        }
        if !m["resume"].is_null() {
            ensure!(valid_id(resume), "Invalid session")
        }
        if !resume.is_empty() {
            for (id, t) in &self.tabs {
                let current = t.info["conversation"]
                    .as_str()
                    .unwrap_or(text(&t.info, "resume"));
                if t.active() && t.info["kind"] == kind && current == resume {
                    ensure!(
                        restored.is_none() && !role && !t.role(),
                        "Conversation already open on this host"
                    );
                    return Ok(id.clone());
                }
            }
        }
        ensure!(role || self.visible().len() < 12, "Session limit reached");
        let cwd = launch::project(text(m, "cwd"))?;
        if kind == "zsh"
            && let Some(s) = m.get("shell")
        {
            ensure!(s.is_string(), "Invalid shell")
        }
        let shell = if kind == "zsh" && !text(m, "shell").is_empty() {
            text(m, "shell")
        } else {
            &self.shells[0]
        };
        let key = restored.map(|(id, _)| id.to_owned()).unwrap_or_else(uuid);
        let status = if role || matches!(kind, "claude" | "antigravity") {
            Some(pty::Status::new(key.clone(), self.tx.clone())?)
        } else {
            None
        };
        let command = launch::command(
            m,
            &cwd,
            shell,
            status.as_ref(),
            launch::Session {
                socket: &self.socket,
                id: &key,
                operator: role,
            },
        )?;
        let proc = pty::Pty::start(command, &key, status, self.tx.clone())?;
        let messages = (!role && kind != "zsh").then(|| {
            activity::watch(
                self.tx.clone(),
                key.clone(),
                kind.into(),
                proc.pid as u32,
                cwd.clone(),
                m["resume"].as_str().map(str::to_owned),
            )
        });
        let number = if let Some((_, n)) = restored {
            n
        } else if role {
            0
        } else {
            self.serial += 1;
            self.layout.add(&key, parent);
            self.serial
        };
        let short = cwd
            .strip_prefix(home()?)
            .map(|p| Path::new("~").join(p))
            .unwrap_or_else(|_| cwd.clone());
        let mut info = json!({"id":key,"kind":kind,"number":number,"cwd":if role{&cwd}else{&short},"shell":(kind=="zsh").then_some(shell),"resume":m["resume"],"activity":{"revision":0,"unseen":false}});
        if role {
            info["operatorUsed"] = json!(false);
            info["launchModel"] = m["model"].clone();
            info["launchEffort"] = m["effort"].clone();
            if kind == "codex" {
                info["contextEmitted"] = Value::Null;
            }
        }
        let mut launch = json!({"cwd":cwd,"kind":kind});
        if m["nativeScreen"] == true {
            launch["nativeScreen"] = json!(true);
        }
        if kind == "zsh" {
            launch["shell"] = json!(shell);
        }
        if role {
            for field in ["model", "effort", "clientGuide"] {
                if !text(m, field).is_empty() {
                    launch[field] = m[field].clone();
                }
            }
        }
        self.tabs.insert(
            key.clone(),
            Tab {
                launch,
                info,
                pty: Some(proc),
                screen: Screen::new(Size(80, 24)),
                sizes: vec![],
                dirty: true,
                messages,
                reported_model: false,
                reported_used: false,
            },
        );
        Ok(key)
    }
    fn replace_operator(&mut self, client: Uuid, request: &Value) -> Result<()> {
        let key = text(request, "id");
        ensure!(
            self.replacement.is_none(),
            "Operator change already in progress"
        );
        let tab = self
            .tabs
            .get_mut(key)
            .filter(|t| t.role() && t.active())
            .context("Operator changed. Reopen its details.")?;
        let mut next = json!({"kind":request["kind"],"model":request["model"],"effort":request["effort"],
            "cwd":tab.launch["cwd"], "nativeScreen":tab.launch["nativeScreen"]});
        next["clientGuide"] = request
            .get("clientGuide")
            .unwrap_or(&tab.launch["clientGuide"])
            .clone();
        launch::validate_operator(&next)?;
        launch::project(text(&next, "cwd"))?;
        if request["fresh"] != true {
            ensure!(
                next["kind"] == tab.launch["kind"],
                "Changing harness requires a new conversation"
            );
            let conversation = tab.info["conversation"]
                .as_str()
                .or(tab.info["resume"].as_str())
                .filter(|id| valid_id(id))
                .context("No conversation ID yet. Send a message first.")?;
            ensure!(
                request["resume"] == conversation,
                "Operator conversation changed. Reopen its details."
            );
            next["resume"] = json!(conversation);
        }
        // Wait for this exact child to exit before attempting to reopen its conversation.
        self.replacement = Some((client, next));
        tab.info["replacing"] = json!(true);
        tab.pty.take();
        self.list(None);
        Ok(())
    }

    fn request(&mut self, id: Uuid, m: &Value) -> Result<()> {
        let op = text(m, "op");
        let key = text(m, "id");
        let peer = &self.clients[&id];
        match op {
            "observe" => self.clients.get_mut(&id).unwrap().observe = true,
            "layout" => {
                let reveal = self.layout.edit(m)?;
                self.list(Some((id, &reveal)))
            }
            "new" => {
                let key = self.create(m, false)?;
                self.list(Some((id, &key)));
                self.attach(id, &key)?
            }
            "operatorCommand" => {
                ensure!(peer.access == Access::Local, "Local access required");
                return self.operator(id, m);
            }
            "operator" => match text(m, "action") {
                "start" => {
                    if self.operator_tab().is_none() {
                        let mut launch = m.clone();
                        guide::restore(&self.store, &mut launch);
                        self.create(&launch, true)?;
                    }
                    self.list(None)
                }
                "hide" => {
                    let p = self.clients.get_mut(&id).unwrap();
                    if let Some(t) = self.tabs.get_mut(&p.panel) {
                        t.release(id)
                    }
                    p.panel.clear()
                }
                "replace" => self.replace_operator(id, m)?,
                "end" => {
                    ensure!(
                        self.replacement.is_none(),
                        "Operator change already in progress"
                    );
                    if self.tabs.get(key).is_some_and(Tab::role) {
                        self.close(key)
                    }
                }
                "show" => {
                    let key = text(
                        &self.operator_tab().context("No active Operator")?.info,
                        "id",
                    )
                    .to_owned();
                    self.attach(id, &key)?
                }
                _ => bail!("Unknown Operator action"),
            },
            "tailscale" | "discover" | "preview" | "scan" | "operatorModels" | "stopScan"
            | "cancelDiscovery" => self.read(id, m.clone())?,
            _ => {
                let Some(tab) = self.tabs.get_mut(key) else {
                    ensure!(op != "attach", "Session ended");
                    return Ok(());
                };
                if tab.role()
                    && (peer.panel != key || !matches!(op, "input" | "size" | "releaseSize"))
                {
                    return Ok(());
                }
                if op == "attach" {
                    return self.attach(id, key);
                }
                if op == "close" {
                    self.close(key);
                    return Ok(());
                }
                if peer.tab != key && peer.panel != key {
                    return Ok(());
                }
                if op == "seen" {
                    let a = &mut tab.info["activity"];
                    if a["unseen"] == true && m["revision"] == a["revision"] {
                        a["unseen"] = json!(false);
                        tab.dirty = true;
                    }
                    return Ok(());
                }
                let Some(proc) = &tab.pty else { return Ok(()) };
                match op {
                    "input" => proc.input(text(m, "data").as_bytes().to_vec())?,
                    "releaseSize" => tab.release(id),
                    "size" => {
                        let (cols, rows) = (
                            m["cols"].as_u64().unwrap_or(0),
                            m["rows"].as_u64().unwrap_or(0),
                        );
                        ensure!(
                            (10..600).contains(&cols) && (2..300).contains(&rows),
                            "Invalid size"
                        );
                        let size = Size(cols as u16, rows as u16);
                        if m["focus"] == false {
                            if let Some(entry) = tab.sizes.iter_mut().find(|x| x.0 == id) {
                                entry.1 = size
                            }
                        } else {
                            tab.sizes.retain(|e| e.0 != id);
                            tab.sizes.push((id, size))
                        }
                        tab.fit()
                    }
                    _ => (),
                }
            }
        }
        Ok(())
    }
    fn handle(&mut self, event: Event) {
        match event {
            Event::Join(id, peer) => {
                self.clients.insert(id, peer);
                self.list(None)
            }
            Event::Leave(id) => {
                self.clients.remove(&id);
                for t in self.tabs.values_mut() {
                    t.release(id)
                }
            }
            Event::Request(id, m) => {
                if self.clients.contains_key(&id)
                    && let Err(e) = self.request(id, &m)
                {
                    self.clients[&id].send(&json!({"error":e.to_string().chars().take(240).collect::<String>(),"request":m["request"],"roleError":m["op"]=="operator"}))
                }
            }
            Event::AssistantMessage(key, session) => {
                if let Some(tab) = self.tabs.get_mut(&key)
                    && tab.active()
                    && tab.info["conversation"]
                        .as_str()
                        .or(tab.info["resume"].as_str())
                        == session.as_deref()
                {
                    let a = &mut tab.info["activity"];
                    a["revision"] = json!(a["revision"].as_u64().unwrap_or(0) + 1);
                    a["unseen"] = json!(true);
                    tab.dirty = true;
                }
            }
            Event::Output(key, bytes) => {
                if let Some(tab) = self.tabs.get_mut(&key) {
                    let before = tab.screen.status.flags();
                    let (data, reply) = tab.screen.feed(&bytes);
                    tab.dirty |= tab.screen.status.flags() != before;
                    if !reply.is_empty()
                        && let Some(p) = &tab.pty
                    {
                        let _ = p.input(reply);
                    }
                    if !data.is_empty() {
                        tab.dirty = true;
                        let msg = json!({"id":key,"data":data});
                        for peer in self.clients.values() {
                            if peer.tab == key || peer.panel == key {
                                peer.send(&msg)
                            }
                        }
                    }
                }
            }
            Event::Exit(key, code) => {
                if self
                    .tabs
                    .get(&key)
                    .is_some_and(|t| t.info["replacing"] == true)
                    && let Some((client, next)) = self.replacement.take()
                {
                    self.close(&key);
                    match self.create(&next, true) {
                        Ok(_) => self.list(None),
                        Err(error) => {
                            if let Some(peer) = self.clients.get(&client) {
                                peer.send(&json!({"roleError":true,"error":format!("Could not restart Operator: {error}")}));
                            }
                        }
                    }
                    return;
                }
                if let Some(tab) = self.tabs.get_mut(&key) {
                    tab.pty.take();
                    tab.messages.take();
                    tab.info["exit"] = json!(code);
                    tab.dirty = true;
                    self.tick();
                    self.list(None)
                }
            }
            Event::Status(key, data) => self.status(&key, data),
            Event::Reply(id, cancel, m) => {
                if !cancel.load(Ordering::Relaxed)
                    && let Some(peer) = self.clients.get(&id)
                {
                    peer.send(&m)
                }
            }
            Event::Stop => (),
        }
    }
}
fn host_build() -> String {
    format!("{} ({})", env!("CARGO_PKG_VERSION"), harnium::REVISION)
}

fn binary_build(path: &Path, name: &str) -> Option<String> {
    let output = history::read_bytes(
        std::process::Command::new(path).arg("--version"),
        None,
        &AtomicBool::new(false),
        Duration::from_secs(2),
        512,
    )
    .ok()?;
    let version = std::str::from_utf8(&output)
        .ok()?
        .trim()
        .strip_prefix(name)?
        .strip_prefix(' ')?;
    (!version.is_empty() && !version.chars().any(char::is_control)).then(|| version.to_owned())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if let [op, ctl, dir, launch @ ..] = args.as_slice()
        && op == "--new-agy"
    {
        return launch::new_agy(ctl, dir, launch);
    }
    if let [action] = args.as_slice()
        && matches!(action.as_str(), "whoami" | "list")
    {
        return transport::discover(action);
    }
    if args.first().is_some_and(|s| s == "operator") {
        return transport::operator(&args[1..]);
    }
    if args.first().is_some_and(|s| s == "--read") {
        return history::worker();
    }
    let mut workspace = 4787u16;
    let root = PathBuf::from(env::var_os("HOME").context("missing HOME")?);
    #[cfg(target_os = "macos")]
    let folder = root.join("Library/Application Support/Harnium");
    #[cfg(not(target_os = "macos"))]
    let folder = root.join(".local/state/harnium");
    if args.as_slice() == ["connect"] {
        return transport::connect(&folder);
    }
    let named_cli = env::args_os()
        .next()
        .is_some_and(|s| Path::new(&s).ends_with("harnium"));
    if !(args.is_empty() && !named_cli)
        && !matches!(
            args.first().map(String::as_str),
            Some("serve" | "--workspace")
        )
    {
        return management::run(&folder, &args);
    }
    let mut it = args
        .iter()
        .skip(usize::from(args.first().is_some_and(|a| a == "serve")));
    while let Some(a) = it.next() {
        match a.as_str() {
            "--workspace" => {
                workspace = it.next().context("missing workspace ID")?.parse()?;
                ensure!(workspace > 0, "invalid workspace ID")
            }
            _ => bail!("unknown option {a}"),
        }
    }
    transport::private(&folder)?;
    let pointer = folder.join("desktop");
    let _ownership = {
        let lock = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(folder.join("host.lock"))?;
        lock.try_lock().context("Harnium host already running")?;
        if let Ok(path) = fs::read_to_string(&pointer)
            && Path::new(path.trim()).parent() == Some(folder.as_path())
            && std::os::unix::net::UnixStream::connect(path.trim()).is_ok()
        {
            println!("An existing Harnium host owns the desktop socket");
            return Ok(());
        }
        lock
    };
    let socket = folder.join(format!("s-{}", std::process::id()));
    let store = folder.join(format!("operator-{workspace}.json"));
    let saved = fs::read(&store)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let (tx, rx) = sync_channel(256);
    let mut host = Host {
        workspace: Some(workspace::Store::new(
            folder.join(format!("workspace-{workspace}.json")),
        )),
        tx: tx.clone(),
        socket: socket.clone(),
        clients: HashMap::new(),
        tabs: BTreeMap::new(),
        serial: 0,
        layout: Default::default(),
        store,
        saved,
        replacement: None,
        shells: launch::shells(),
        build: json!({"host":host_build(), "harnctl":launch::ctl().ok().and_then(|path| binary_build(&path,"harnctl"))}),
        hostname: hostname::get()?.to_string_lossy().to_string(),
    };
    let mut signals =
        signal_hook::iterator::Signals::new([libc::SIGINT, libc::SIGTERM, libc::SIGHUP])?;
    transport::listen(&socket, tx.clone())?;
    thread::spawn(move || {
        if signals.forever().next().is_some() {
            let _ = tx.send(Event::Stop);
        }
    });
    host.restore_workspace()?;
    host.checkpoint();
    transport::save(&pointer, socket.to_str().context("invalid socket")?)?;
    println!("Harnium desktop ready");
    let mut last = Instant::now();
    loop {
        let period = Duration::from_millis(350);
        if last.elapsed() >= period {
            let shell_changed = host
                .tabs
                .values()
                .any(|t| t.dirty && t.info["kind"] == "zsh");
            host.tick();
            if shell_changed {
                host.checkpoint();
            }
            last = Instant::now()
        }
        match rx.recv_timeout(period.saturating_sub(last.elapsed())) {
            Ok(Event::Stop) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(e) => {
                let save = match &e {
                    Event::Request(_, m) => matches!(
                        text(m, "op"),
                        "new" | "layout" | "close" | "seen" | "operatorCommand"
                    ),
                    Event::Exit(..) | Event::AssistantMessage(..) | Event::Status(..) => true,
                    _ => false,
                };
                host.handle(e);
                if save {
                    host.checkpoint();
                }
            }
            Err(_) => (),
        }
    }
    host.tick();
    host.checkpoint();
    drop(host);
    if fs::read_to_string(&pointer).is_ok_and(|s| s.trim() == socket.to_string_lossy()) {
        let _ = fs::remove_file(pointer);
    }
    let _ = fs::remove_file(socket);
    Ok(())
}

#[cfg(test)]
mod tests;
