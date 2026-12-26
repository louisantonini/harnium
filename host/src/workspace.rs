use crate::*;
use std::collections::HashSet;

// A rollback through an older updater may have left both files. Each host
// replaces its own reference atomically, so a newer write supersedes the other.
pub fn operator_reference(folder: &Path, workspace: u16, legacy: bool) -> Result<PathBuf> {
    let current = folder.join(format!("operator-{workspace}.json"));
    let old = folder.join(format!("supervisor-{workspace}.json"));
    let (target, alternate) = if legacy {
        (old, current)
    } else {
        (current, old)
    };
    if alternate.try_exists()? {
        ensure!(
            alternate.symlink_metadata()?.is_file(),
            "unexpected Operator reference"
        );
        if !target.try_exists()? {
            fs::rename(alternate, &target)?;
        } else {
            let metadata = target.symlink_metadata()?;
            ensure!(metadata.is_file(), "unexpected Operator reference");
            let valid = |path: &Path| -> Result<bool> {
                Ok(serde_json::from_slice::<Value>(&fs::read(path)?)
                    .is_ok_and(|v| valid_id(text(&v, "resume"))))
            };
            let target_valid = valid(&target)?;
            let other_valid = valid(&alternate)?;
            ensure!(
                target_valid || other_valid,
                "no valid saved Operator reference"
            );
            if other_valid
                && (!target_valid || alternate.metadata()?.modified()? > metadata.modified()?)
            {
                fs::rename(alternate, &target)?;
            } else {
                fs::remove_file(alternate)?;
            }
        }
    }
    Ok(target)
}

pub struct Store {
    path: PathBuf,
    last: String,
}

impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            last: String::new(),
        }
    }
}

impl Tab {
    fn record(&self) -> Value {
        let info = &self.info;
        let mut launch = self.launch.clone();
        if info["kind"] == "zsh" {
            if let Some(cwd) = self.pty.as_ref().and_then(pty::Pty::directory) {
                launch["cwd"] = json!(cwd);
            }
        } else {
            launch["resume"] = info["conversation"]
                .as_str()
                .map_or_else(|| info["resume"].clone(), Value::from);
        }
        let a = &info["activity"];
        json!({"id":info["id"], "number":info["number"], "launch":launch,
               "revision":a["revision"],"unseen":a["unseen"],"exit":info["exit"],"unavailable":info["unavailable"]})
    }
}

impl Host {
    pub fn checkpoint(&mut self) {
        let Some(store) = &mut self.workspace else {
            return;
        };
        let sessions: Vec<_> = self
            .tabs
            .values()
            .filter(|t| !t.role())
            .map(Tab::record)
            .collect();
        let data = json!({"layout":self.layout.0,"sessions":sessions}).to_string();
        if data == store.last {
            return;
        }
        match transport::save(&store.path, &data) {
            Ok(()) => store.last = data,
            Err(e) => eprintln!("Could not save workspace: {e}"),
        }
    }

    pub fn restore_workspace(&mut self) -> Result<()> {
        let Some(store) = &self.workspace else {
            return Ok(());
        };
        let bytes = match fs::read(&store.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        let data: Value = serde_json::from_slice(&bytes).context("Unreadable workspace")?;
        let rows = data["sessions"]
            .as_array()
            .context("Missing workspace sessions")?;
        let layout = data["layout"]
            .as_array()
            .context("Missing workspace layout")?;
        ensure!(
            rows.len() <= 12 && layout.len() <= 112,
            "Invalid workspace size"
        );
        let mut ids = HashSet::new();
        let mut tabs = HashSet::new();
        for row in layout {
            let id = text(row, "id");
            ensure!(
                valid_id(id) && ids.insert(id) && row["parent"].is_string(),
                "Invalid layout entry"
            );
            if !row["group"].as_bool().context("Missing group flag")? {
                tabs.insert(id);
            }
        }
        self.layout.0 = layout.clone();
        for row in layout {
            let mut parent = text(row, "parent");
            let mut ancestors = HashSet::new();
            while !parent.is_empty() {
                self.layout.check(parent)?;
                ensure!(ancestors.insert(parent), "Circular workspace group");
                parent = text(layout.iter().find(|r| r["id"] == parent).unwrap(), "parent");
            }
        }
        for row in rows {
            ensure!(
                tabs.remove(text(row, "id"))
                    && row["number"]
                        .as_u64()
                        .is_some_and(|n| n > 0 && n < i64::MAX as u64)
                    && Path::new(text(&row["launch"], "cwd")).is_absolute()
                    && matches!(
                        text(&row["launch"], "kind"),
                        "codex" | "claude" | "antigravity" | "zsh"
                    ),
                "Invalid session record"
            );
        }
        ensure!(tabs.is_empty(), "Missing workspace session");
        for row in rows {
            self.restore_tab(row);
        }
        Ok(())
    }

    fn restore_tab(&mut self, row: &Value) {
        let id = text(row, "id");
        let number = row["number"].as_u64().unwrap();
        self.serial = self.serial.max(number);
        let launch = &row["launch"];
        let activity = json!({"revision":row["revision"],"unseen":row["unseen"]});
        let reason = if row["exit"].is_number() {
            row["unavailable"]
                .as_str()
                .unwrap_or("Session ended before the host restarted.")
        } else if launch["kind"] != "zsh" && !valid_id(text(launch, "resume")) {
            "No saved conversation ID was available at restart."
        } else {
            match self.launch_tab(launch, false, Some((id, number))) {
                Ok(_) => {
                    self.tabs.get_mut(id).unwrap().info["activity"] = activity;
                    return;
                }
                Err(e) => {
                    eprintln!("Could not restore session {id}: {e}");
                    "Could not reopen the session. Check the directory and program."
                }
            }
        };
        let mut screen = Screen::new(Size(80, 24));
        screen.feed(reason.as_bytes());
        let info = json!({"id":id,"number":number,"kind":launch["kind"],"cwd":launch["cwd"],
            "shell":launch["shell"],"resume":launch["resume"],"activity":activity,
            "exit":row["exit"].as_i64().unwrap_or(-1),"unavailable":reason});
        self.tabs.insert(
            id.into(),
            Tab {
                info,
                launch: launch.clone(),
                pty: None,
                screen,
                sizes: vec![],
                dirty: false,
                messages: None,
                reported_model: false,
                reported_used: false,
            },
        );
    }
}
