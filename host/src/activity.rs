use crate::*;
use regex::Regex;
use std::sync::LazyLock;
macro_rules! re {
    ($p:literal) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($p).unwrap());
        &*RE
    }};
}

// Display hints only. These observations never authorize operations.
fn estimate(tab: &mut Tab) {
    let lines = tab.screen.lines(tab.screen.size.1 as usize);
    let nonempty = lines
        .iter()
        .rposition(|l| !l.is_empty())
        .map_or(0, |i| i + 1);
    let header = lines[..lines.len().min(4)].join("\n");
    let footer = lines[nonempty.saturating_sub(4)..nonempty].join("\n");
    let kind = text(&tab.info, "kind").to_owned();
    let a = &mut tab.info["activity"];
    if let Some(dir) = &tab.screen.directory {
        a["directory"] = json!(dir)
    } else if let Some(proc) = &tab.pty
        && let Some(dir) = proc.directory()
    {
        a["directory"] = json!(dir);
    }
    if kind == "zsh" {
        return;
    }
    if let Some(v) =
        re!(r"(?i)(?:OpenAI Codex \(v|Claude Code v|Antigravity (?:CLI )?v)(\d+\.\d+\.\d+)")
            .captures(&header)
    {
        a["version"] = json!(&v[1])
    }
    if kind=="codex"&&let Some(m)=re!(r"(?im)^\s*(GPT-\d+(?:\.\d+)?(?:[ -][a-z0-9]+)?)\s+(minimal|low|medium|high|xhigh|max|ultra|persistent)\s*[·│|]").captures(&footer){
 a["model"]=json!(&m[1]);a["effort"]=json!(&m[2]);
 }
    if kind == "claude"
        && !tab.reported_model
        && let Some(m) = re!(r"(?i)\b(Opus|Sonnet|Haiku) \d+(?:\.\d+)?\b").find(&header)
    {
        a["model"] = json!(m.as_str());
    }
    if !tab.reported_used {
        for field in footer.split(['·', '│', '|', '\n']) {
            if let Some(v) = re!(r"(?i)^(?:context (\d{1,3})%|(\d{1,3})% context) (used|left)$")
                .captures(field.trim())
                && let Ok(used) = v
                    .get(1)
                    .or_else(|| v.get(2))
                    .unwrap()
                    .as_str()
                    .parse::<u8>()
                && used <= 100
            {
                a["used"] = json!(if v[3].eq_ignore_ascii_case("left") {
                    100 - used
                } else {
                    used
                })
            }
        }
    }
}

impl Host {
    pub fn tick(&mut self) {
        for (key, t) in &mut self.tabs {
            if !t.dirty {
                continue;
            }
            t.dirty = false;
            estimate(t);
            let flags = t.active().then(|| t.screen.status.flags()).flatten();
            let a = &mut t.info["activity"];
            if let Some((working, waiting)) = flags {
                a["working"] = json!(working);
                a["waiting"] = json!(waiting);
            } else if let Some(fields) = a.as_object_mut() {
                fields.remove("working");
                fields.remove("waiting");
            }
            let update = json!({"id":key,"activity":a});
            for p in self.clients.values() {
                if p.observe {
                    p.send(&update)
                }
            }
        }
    }
    pub fn status(&mut self, key: &str, v: Value) {
        let Some(t) = self.tabs.get_mut(key) else {
            return;
        };
        if !t.active() {
            return;
        }
        if let Some(emitted) = v["context_emitted"].as_bool()
            && t.role()
            && t.info["kind"] == "codex"
        {
            t.info["contextEmitted"] = json!(emitted);
            self.list(None);
            return;
        }
        if let Some(dir) = v["workspace"]["current_dir"]
            .as_str()
            .or_else(|| v["cwd"].as_str())
            .filter(|s| s.starts_with('/') && s.len() <= 4096)
        {
            t.screen.directory = Some(dir.to_owned());
        }
        let a = &mut t.info["activity"];
        if let Some(used) = v["context_window"]["used_percentage"]
            .as_f64()
            .filter(|v| (0.0..=100.0).contains(v))
        {
            a["used"] = json!(used.round() as u8);
            t.reported_used = true
        }
        if let Some(model) = v["model"]["display_name"]
            .as_str()
            .or_else(|| v["model"]["id"].as_str())
            .filter(|s| s.len() <= 128)
        {
            a["model"] = json!(model);
            t.reported_model = true
        }
        t.dirty = true;
        if let Some(id) = ["session_id", "conversation_id", "conversationId"]
            .iter()
            .find_map(|k| v[*k].as_str())
            .filter(|s| valid_id(s))
            && (t.info["conversation"] != id || (t.role() && self.saved["resume"] != id))
        {
            if let Some(sender) = &t.messages {
                let _ = sender.try_send(id.into());
            }
            t.info["conversation"] = json!(id);
            if t.role() {
                let mut reference = t.launch.clone();
                reference["resume"] = json!(id);
                reference.as_object_mut().unwrap().remove("clientGuide");
                if let Err(e) = transport::save(&self.store, &reference.to_string()) {
                    eprintln!("Could not save Operator reference: {e}")
                } else {
                    self.saved = reference;
                    if let Err(e) = guide::save(&self.store, &self.saved, &t.launch["clientGuide"])
                    {
                        eprintln!("Could not save Operator guide: {e}")
                    }
                }
            }
            self.list(None)
        }
    }
}

// Keep filesystem and process inspection off the PTY loop. Dropping the tab stops observation.
pub fn watch(
    tx: Bus,
    key: String,
    kind: String,
    pid: u32,
    cwd: PathBuf,
    mut session: Option<String>,
) -> SyncSender<String> {
    use harnium::harnesses::terminal::AssistantMessages;
    use std::sync::mpsc::RecvTimeoutError;
    let (send, receive) = sync_channel::<String>(8);
    thread::spawn(move || {
        let mut resumed = session.is_some();
        let mut source = None;
        let mut delay = Duration::from_millis(300);
        loop {
            if source.is_none() {
                source =
                    AssistantMessages::open(&kind, pid, &cwd, session.as_deref(), resumed).ok();
            }
            if let Some(messages) = &mut source {
                if session.is_none() {
                    let id = messages.session_id().to_owned();
                    if tx
                        .send(Event::Status(key.clone(), json!({"session_id":id})))
                        .is_err()
                    {
                        break;
                    }
                    session = Some(id);
                }
                delay = Duration::from_millis(500);
                match messages.poll() {
                    Ok(Some(_)) => {
                        if tx
                            .send(Event::AssistantMessage(key.clone(), session.clone()))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(None) => (),
                    Err(_) => break,
                }
            } else {
                delay = (delay * 2).min(Duration::from_secs(8));
            }
            match receive.recv_timeout(delay) {
                Ok(id) if session.as_ref() != Some(&id) => {
                    resumed = session.is_some();
                    session = Some(id);
                    source = None;
                    delay = Duration::from_millis(300);
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => (),
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    send
}
