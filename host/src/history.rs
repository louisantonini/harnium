use crate::*;
use harnium::{
    core::{Inputs, Output, Streams},
    harnesses::HARNESSES,
};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

// This worker runs with the selected cwd and environment. It never mutates
// the parent host's process-wide settings. Only the read bindings below exist here.
pub fn worker() -> Result<()> {
    let req: Value = serde_json::from_reader(io::stdin())?;
    let kind = text(&req, "kind");
    let key = text(&req, "binding");
    ensure!(
        matches!(
            key,
            "session.index" | "session.text" | "protocol.model.list"
        ),
        "invalid read"
    );
    if kind == "claude" && req["inputs"]["sdk"].is_null() {
        use harnium::harnesses::claude::history;
        let inputs = &req["inputs"];
        let page = match key {
            "session.index" => history::index(inputs["cursor"].as_str()),
            "session.text" => {
                history::messages(Path::new(text(inputs, "project")), text(inputs, "session"))
            }
            _ => bail!("unsupported Claude read"),
        }
        .map_err(|e| anyhow!("{e}"))?;
        return Ok(serde_json::to_writer(io::stdout(), &page)?);
    }
    let h = HARNESSES
        .iter()
        .find(|h| h.name == kind)
        .context("unknown harness")?;
    let binding = h
        .interfaces
        .iter()
        .flat_map(|i| i.bindings())
        .find(|b| b.name == key)
        .context("unsupported read")?;
    let mut inputs = Inputs::default();
    let mut cmd = Command::new(launch::ctl()?);
    cmd.arg(kind)
        .args(binding.command().unwrap().split_whitespace());
    for (k, v) in req["inputs"].as_object().context("missing inputs")? {
        if v.is_null() {
            continue;
        }
        cmd.arg(format!("--{k}"));
        if v == true {
            inputs.flags.insert(k.clone());
        } else {
            let s = v.as_str().context("invalid input")?;
            cmd.arg(s);
            inputs.values.insert(k.clone(), vec![s.into()]);
        }
    }
    // Preserve explicitly selected external harnctl installations.
    if env::var_os("HARNCTL").is_some() {
        let output = cmd.output()?;
        ensure!(output.status.success(), "external read failed");
        let raw: Value = serde_json::from_slice(&output.stdout)?;
        return Ok(serde_json::to_writer(io::stdout(), &raw["result"])?);
    }
    let mut streams = Streams {
        input: None,
        supervisor: None,
        output: &mut io::sink(),
        event: &mut |_| Ok(()),
        disconnected: &|| Ok(false),
    };
    let result = h
        .execute(binding, &inputs, &mut streams)
        .and_then(|e| e.result)
        .map_err(|e| anyhow!("{e}"))?;
    let Output::Json(out) = result else {
        bail!("unexpected read response")
    };
    serde_json::to_writer(io::stdout(), &out)?;
    Ok(())
}
fn call(
    kind: &str,
    key: &str,
    mut inputs: Value,
    cwd: &Path,
    cancel: &AtomicBool,
) -> Result<Value> {
    ensure!(
        matches!(kind, "codex" | "claude" | "antigravity"),
        "Unknown harness"
    );
    ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
    if kind == "claude" && (env::var_os("CLAUDE_SDK").is_some() || env::var_os("HARNCTL").is_some())
    {
        inputs["sdk"] =
            json!(env::var_os("CLAUDE_SDK").map(PathBuf::from).unwrap_or(
                local_root()?.join(".local/node_modules/@anthropic-ai/claude-agent-sdk")
            ));
    }
    let req = json!({"kind":kind,"binding":key,"inputs":inputs});
    read_json(
        Command::new(env::current_exe()?)
            .arg("--read")
            .current_dir(cwd),
        Some(req),
        cancel,
        Duration::from_secs(30),
        48 * 1024 * 1024,
    )
}

pub fn read_json(
    cmd: &mut Command,
    request: Option<Value>,
    cancel: &AtomicBool,
    timeout: Duration,
    limit: u64,
) -> Result<Value> {
    Ok(serde_json::from_slice(&read_bytes(
        cmd, request, cancel, timeout, limit,
    )?)?)
}

pub fn read_bytes(
    cmd: &mut Command,
    request: Option<Value>,
    cancel: &AtomicBool,
    timeout: Duration,
    limit: u64,
) -> Result<Vec<u8>> {
    let mut proc = cmd
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = proc.stdin.take().unwrap();
    let mut output = proc.stdout.take().unwrap();
    let reader = thread::spawn(move || -> Result<Vec<u8>> {
        let mut buf = vec![];
        (&mut output).take(limit + 1).read_to_end(&mut buf)?;
        ensure!(buf.len() <= limit as usize, "response too large");
        Ok(buf)
    });
    let sent = request
        .map(|req| input.write_all(req.to_string().as_bytes()))
        .transpose();
    drop(input);
    let start = Instant::now();
    loop {
        if let Some(exit) = proc.try_wait()? {
            ensure!(exit.success(), "harness read failed");
            break;
        }
        if sent.is_err() || cancel.load(Ordering::Relaxed) || start.elapsed() > timeout {
            unsafe {
                libc::kill(-(proc.id() as i32), libc::SIGKILL);
            }
            let _ = proc.wait();
            if start.elapsed() > timeout {
                return Err(io::Error::from(io::ErrorKind::TimedOut).into());
            }
            bail!("read cancelled")
        }
        thread::sleep(Duration::from_millis(15))
    }
    reader.join().map_err(|_| anyhow!("read worker stopped"))?
}
fn array(v: &Value) -> Result<&Vec<Value>> {
    v.as_array().context("expected list")
}
fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}
fn first(v: &Value, keys: &[&str]) -> String {
    keys.iter()
        .map(|k| text(v, k))
        .find(|s| !s.trim().is_empty())
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn index(m: &Value, cancel: &AtomicBool) -> Result<Value> {
    let kind = text(m, "kind");
    let cwd = home()?;
    let mut params = json!({"all-projects":true});
    if !text(m, "cursor").is_empty() {
        params["cursor"] = m["cursor"].clone()
    }
    let page = call(kind, "session.index", params, &cwd, cancel)?;
    let mut rows = vec![];
    let mut directories = HashMap::new();
    for r in array(&page["rows"])? {
        ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
        let id = text(r, "id");
        if !valid_id(id) {
            continue;
        }
        let mut title = first(
            r,
            &[
                "name",
                "title",
                "custom_title",
                "summary",
                "first_prompt",
                "preview",
            ],
        );
        if title.is_empty() {
            title = "Untitled session".into()
        }
        let path = text(r, "path");
        if !path.starts_with('/')
            || !r["parent"].is_null()
            || matches!(path, "/var/empty" | "/private/var/empty")
        {
            continue;
        }
        let time = r["updated"]
            .as_i64()
            .or_else(|| {
                chrono::DateTime::parse_from_rfc3339(text(r, "updated"))
                    .ok()
                    .map(|t| t.timestamp_millis())
            })
            .unwrap_or(0);
        let sample = cut(&first(r, &["preview", "first_prompt"]), 480);
        let title = cut(&title, 160);
        let available = *directories
            .entry(path)
            .or_insert_with(|| Path::new(path).is_dir());
        rows.push(json!({
            "id":id,"title":title,"kind":kind,"sample":if sample==title{""}else{&sample},
            "time":time,"path":path,"directoryAvailable":available
        }))
    }
    Ok(json!({"rows":rows,"next":page["next"]}))
}
fn preview(m: &Value, query: &str, cancel: &AtomicBool) -> Result<Value> {
    let kind = text(m, "kind");
    let id = text(m, "id");
    let path = text(m, "path");
    ensure!(valid_id(id) && path.starts_with('/'), "Invalid session");
    let mut args = json!({"session":id,"project":path});
    if kind == "codex" {
        args["limit"] = json!("24");
        args["max-frame-bytes"] = json!("16777216")
    }
    if kind == "antigravity" {
        args["limit"] = json!("1024")
    }
    let page = call(kind, "session.text", args, &home()?, cancel)?;
    let all = array(&page["messages"])?;
    let term = query.trim().to_lowercase();
    let hit = if term.is_empty() {
        None
    } else {
        all.iter()
            .rposition(|v| text(v, "text").to_lowercase().contains(&term))
    };
    let end = hit.map_or(all.len(), |i| i + 1);
    let mut lines = vec![];
    for v in all[..end].iter().rev().take(8) {
        let s = text(v, "text");
        let lower = s.to_lowercase();
        let from = lower
            .find(&term)
            .map_or(0, |i| lower[..i].chars().count().saturating_sub(65));
        let mut chars = s.chars().skip(from);
        let mut excerpt = String::new();
        if from != 0 {
            excerpt.push('…')
        }
        excerpt.extend(chars.by_ref().take(1800));
        if chars.next().is_some() {
            excerpt.push('…')
        }
        lines.push(json!({"user":v["user"],"text":excerpt}))
    }
    let snippet = hit.map(|_| cut(text(&lines[0], "text"), 300));
    if m["operator"] == true {
        lines.reverse();
    }
    Ok(json!({"lines":lines,"match":snippet,"partial":page["partial"]}))
}
fn catalog(cancel: &AtomicBool) -> Result<Value> {
    let mut models = vec![];
    let mut cursor = Value::Null;
    let mut seen = std::collections::HashSet::new();
    loop {
        let page = call(
            "codex",
            "protocol.model.list",
            json!({"cursor":cursor}),
            &home()?,
            cancel,
        )?;
        for m in array(&page["data"])?.iter().filter(|v| v["hidden"] != true) {
            let efforts: Vec<_> = array(&m["supportedReasoningEfforts"])?
                .iter()
                .map(|e| &e["reasoningEffort"])
                .collect();
            models.push(json!({"id":m["model"],"name":m["displayName"],"primary":m["isDefault"],"preferred":m["defaultReasoningEffort"],"efforts":efforts}));
        }
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
        ensure!(
            seen.len() < 100 && seen.insert(cursor.clone()),
            "invalid model cursor"
        )
    }
    Ok(json!({"kind":"codex","version":"","models":models}))
}
impl Host {
    pub fn read(&mut self, id: Uuid, m: Value) -> Result<()> {
        let peer = self.clients.get_mut(&id).unwrap();
        let op = text(&m, "op");
        if op == "cancelDiscovery" {
            for (key, token) in &peer.tasks {
                if key == "tailscale" {
                    continue;
                }
                token.store(true, Ordering::Relaxed)
            }
            return Ok(());
        }
        if op == "stopScan" {
            peer.cancel("scan");
            return Ok(());
        }
        let key = if op == "discover" {
            let kind = text(&m, "kind");
            ensure!(
                matches!(kind, "codex" | "claude" | "antigravity"),
                "unknown harness"
            );
            format!("index/{kind}")
        } else {
            op.into()
        };
        peer.cancel(&key);
        let cancel = Arc::new(AtomicBool::new(false));
        peer.tasks.insert(key, cancel.clone());
        let bus = self.tx.clone();
        thread::spawn(move || {
            let send = |v: Value| {
                let _ = bus.send(Event::Reply(id, cancel.clone(), v));
            };
            let reply = |mut v: Value| {
                v["token"] = m["token"].clone();
                send(json!({"discovery":v}))
            };
            match text(&m, "op") {
                "tailscale" => send(json!({"tailscale":tailscale::discover(&cancel)})),
                "operatorModels" => send(
                    json!({"catalog":catalog(&cancel).unwrap_or_else(|_|json!({"models":[],"version":""}))}),
                ),
                "scan" => {
                    for row in m["rows"].as_array().into_iter().flatten().take(8) {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let mut v = preview(row, text(&m, "query"), &cancel)
                            .unwrap_or_else(|_| json!({"failed":true}));
                        v.as_object_mut().unwrap().remove("lines");
                        v["id"] = row["id"].clone();
                        v["kind"] = row["kind"].clone();
                        reply(v)
                    }
                    reply(json!({"done":true}))
                }
                _ => {
                    let result = if m["op"] == "preview" {
                        preview(&m, text(&m, "query"), &cancel)
                    } else {
                        index(&m, &cancel)
                    };
                    match result {
                        Ok(v) if m["operator"] == true => send(json!({"result":v})),
                        Ok(v) => reply(v),
                        Err(e) if m["operator"] == true => {
                            send(json!({"error":e.to_string(),"request":m["request"]}))
                        }
                        Err(e) if m["kind"] == "claude" => {
                            let retryable = e.downcast_ref::<io::Error>().is_some_and(|err| {
                                matches!(
                                    err.kind(),
                                    io::ErrorKind::TimedOut
                                        | io::ErrorKind::Interrupted
                                        | io::ErrorKind::WouldBlock
                                )
                            });
                            reply(json!({"failed":true,"retryable":retryable}))
                        }
                        Err(_) => reply(json!({"failed":true})),
                    }
                }
            }
        });
        Ok(())
    }
    pub fn operator(&mut self, id: Uuid, m: &Value) -> Result<()> {
        if let Some(launch) = m["operatorSession"].as_str() {
            let role = self
                .tabs
                .get_mut(launch)
                .filter(|t| t.role() && t.active())
                .context("Operator launch has ended. Use the current launch instructions.")?;
            if role.info["operatorUsed"] != true {
                role.info["operatorUsed"] = json!(true);
                self.list(None);
            }
        }
        let action = text(m, "action");
        let key = text(m, "id");
        let args = &m["args"];
        let value = match action {
            "guide" => {
                let role = self.operator_tab().context("Missing Operator")?;
                ensure!(
                    role.info["id"] == m["operatorSession"],
                    "Missing Operator session ID"
                );
                let topic = m["id"].as_str().map(str::to_owned);
                json!(guide::show(
                    text(&role.launch, "clientGuide"),
                    topic.as_slice()
                )?)
            }
            "rename" | "group" | "move" | "ungroup" => {
                let result = self.layout.operator_edit(action, key, args)?;
                self.list(None);
                result
            }
            "saved" => {
                return self.read(
                    id,
                    json!({"op":"discover","kind":key,"cursor":args[0],"operator":true}),
                );
            }
            "history" => {
                return self.read(
                    id,
                    json!({"op":"preview","kind":key,"id":args[0],"path":args[1],"operator":true}),
                );
            }
            "launch" => {
                let key =
                    self.create(&json!({"kind":key,"cwd":args[0],"resume":args[1]}), false)?;
                self.list(None);
                self.tabs[&key].info.clone()
            }
            "list" => {
                let tabs: Vec<_> = self
                    .visible()
                    .into_iter()
                    .map(|info| {
                        let mut v = info.clone();
                        v["pid"] = json!(self.tabs[text(info, "id")].pty.as_ref().map(|p| p.pid));
                        v
                    })
                    .collect();
                let alongside: std::collections::BTreeSet<_> = self
                    .clients
                    .values()
                    .filter(|p| !p.tab.is_empty() && !p.panel.is_empty())
                    .map(|p| &p.tab)
                    .collect();
                json!({"tabs":tabs,"layout":self.layout.0,"alongside":alongside})
            }
            "read" | "input" | "close" => {
                let t = self
                    .tabs
                    .get(key)
                    .filter(|t| !t.role())
                    .context("Unknown terminal")?;
                match action {
                    "read" => json!({"id":key,"text":t.screen.lines(200).join("\n").trim_end()}),
                    "input" => {
                        let data = args[0].as_str().context("Missing data")?;
                        t.pty
                            .as_ref()
                            .context("Session ended")?
                            .input(data.as_bytes().into())?;
                        json!({"action":action,"id":key})
                    }
                    "close" => {
                        self.close(key);
                        json!({"action":action,"id":key})
                    }
                    _ => unreachable!(),
                }
            }
            _ => bail!("Unknown action. Run operator help for available commands."),
        };
        self.clients[&id].send(&json!({"result":value}));
        Ok(())
    }
}
