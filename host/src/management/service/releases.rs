use super::*;

const STORE: &str = ".harnium-releases";
const FILES: [&str; 2] = ["harnium-host", "harnctl"];
const SLOTS: [&str; 3] = ["current", "staged", "previous"];
const STATE: [&str; 4] = [
    "workspace-4787.json",
    "operator-4787.json",
    "operator-4787.guide.json",
    "supervisor-4787.json",
];

fn pair(dir: &Path) -> Result<String> {
    let host = binary_build(&dir.join(FILES[0]), "harnium").context("invalid harnium-host")?;
    let ctl = binary_build(&dir.join(FILES[1]), "harnctl").context("invalid harnctl")?;
    ensure!(host == ctl, "host {host} and harnctl {ctl} must match");
    Ok(host)
}

fn compatible(dir: &Path) -> Result<()> {
    let output = history::read_bytes(
        Command::new(dir.join(FILES[0])).arg("--protocol-version"),
        None,
        &AtomicBool::new(false),
        Duration::from_secs(2),
        32,
    )
    .context("candidate host does not report its protocol")?;
    ensure!(
        std::str::from_utf8(&output)?.trim() == transport::PROTOCOL_VERSION.to_string(),
        "candidate requires a different Harnium protocol"
    );
    Ok(())
}

fn replace_link(path: &Path, target: &Path) -> Result<()> {
    let temp = tempfile::tempdir_in(path.parent().unwrap())?;
    let link = temp.path().join("link");
    symlink(target, &link)?;
    fs::rename(link, path)?;
    Ok(())
}

impl Service {
    fn store(&self) -> PathBuf {
        self.bin.join(STORE)
    }

    fn slot(&self, slot: &str) -> Result<Option<PathBuf>> {
        let path = self.store().join(slot);
        match fs::read_link(path) {
            Ok(id) => {
                ensure!(
                    id.to_str().is_some_and(valid_id),
                    "invalid {slot} release link"
                );
                let dir = self.store().join(id);
                ensure!(dir.symlink_metadata()?.is_dir(), "invalid {slot} release");
                Ok(Some(dir))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn select(&self, slot: &str, dir: &Path) -> Result<()> {
        replace_link(
            &self.store().join(slot),
            Path::new(dir.file_name().unwrap()),
        )
    }

    fn collect(&self) -> Result<()> {
        let mut keep = Vec::new();
        for name in SLOTS {
            if let Some(dir) = self.slot(name)? {
                keep.push(dir);
            }
        }
        for item in fs::read_dir(self.store())? {
            let item = item?;
            if item.file_name().to_str().is_some_and(valid_id)
                && item.file_type()?.is_dir()
                && !keep.contains(&item.path())
            {
                fs::remove_dir_all(item.path())?;
            }
        }
        Ok(())
    }

    fn publish(&self, source: &Path, slot: &str, legacy: bool) -> Result<String> {
        fs::create_dir_all(&self.bin)?;
        ensure!(!self.bin.is_symlink(), "unexpected installation symlink");
        transport::private(&self.store())?;
        let temp = tempfile::tempdir_in(self.store())?;
        for file in FILES {
            let src = source.join(file);
            ensure!(
                src.is_file() && src.metadata()?.permissions().mode() & 0o111 != 0,
                "missing executable {}",
                src.display()
            );
            let dst = temp.path().join(file);
            fs::copy(src, &dst)?;
            fs::set_permissions(dst, fs::Permissions::from_mode(0o700))?;
        }
        let version = pair(temp.path())?;
        if !legacy {
            compatible(temp.path())?;
        }
        fs::write(temp.path().join("version"), &version)?;
        let dir = self.store().join(uuid());
        fs::rename(temp.path(), &dir)?;
        self.select(slot, &dir)?;
        self.collect()?;
        Ok(version)
    }

    fn link_pair(&self) -> Result<()> {
        for name in FILES {
            let target = Path::new(STORE).join("current").join(name);
            replace_link(&self.bin.join(name), &target)?;
        }
        Ok(())
    }

    pub(super) fn first_install(&self, source: &Path) -> Result<()> {
        ensure!(!self.store().try_exists()?, "existing release store");
        self.publish(source, "current", false).inspect_err(|_| {
            let _ = fs::remove_dir(self.store());
        })?;
        self.link_pair()
    }

    pub(super) fn managed(&self) -> Result<()> {
        self.check_paths()?;
        ensure!(
            self.links.join("harnium-host").is_symlink()
                && !self.bin.is_symlink()
                && !self.store().is_symlink(),
            "missing or unmanaged Harnium installation"
        );
        for name in FILES {
            let path = self.bin.join(name);
            ensure!(
                path.is_file()
                    && (!path.is_symlink()
                        || fs::read_link(&path)? == Path::new(STORE).join("current").join(name)),
                "unexpected installed executable {}",
                path.display()
            );
        }
        Ok(())
    }

    pub(super) fn stage(&self, source: &Path) -> Result<()> {
        self.managed()?;
        let version = self.publish(source, "staged", false)?;
        println!("Staged {version}. Activation interrupts running sessions and loses drafts.");
        if self.slot("current")?.is_none() {
            println!("For the first activation, run this outside Harnium:");
            println!(
                "'{}' update --activate",
                self.store()
                    .join("staged/harnium-host")
                    .display()
                    .to_string()
                    .replace('\'', "'\\''")
            );
        } else {
            println!("Run harnium update --activate outside Harnium.");
        }
        Ok(())
    }

    pub(in crate::management) fn update_status(&self) -> Result<Value> {
        let running = snapshot(&self.folder)?;
        let state = running
            .as_ref()
            .map(|(_, state)| state)
            .unwrap_or(&Value::Null);
        let mut status = json!({
            "protocolVersion":transport::PROTOCOL_VERSION,
            "executable":host_build(),
            "installed":self.bin.join("harnium-host").is_file(),
            "running":running.is_some(),
            "build":state["build"],
            "sessions":active(state).count(),
            "operator":operator_session(state).is_some()
        });
        for slot in SLOTS {
            if let Some(dir) = self.slot(slot)? {
                status[slot] = json!({"id":dir.file_name().unwrap().to_str(), "version":fs::read_to_string(dir.join("version"))?});
            }
        }
        Ok(status)
    }

    pub(in crate::management) fn report_releases(&self) -> Result<()> {
        for (slot, label) in [
            ("current", "Selected"),
            ("staged", "Staged"),
            ("previous", "Previous"),
        ] {
            if let Some(dir) = self.slot(slot)? {
                println!(
                    "{label:<14}{}",
                    fs::read_to_string(dir.join("version"))?.escape_default()
                );
            }
        }
        Ok(())
    }

    pub(super) fn remove_releases(&self) -> Result<()> {
        if !self.store().try_exists()? {
            return Ok(());
        }
        transport::private(&self.store())?;
        for name in SLOTS {
            if self.slot(name)?.is_some() {
                fs::remove_file(self.store().join(name))?;
            }
        }
        self.collect()?;
        fs::remove_dir(self.store())?;
        Ok(())
    }

    pub(in crate::management) fn switch(
        &self,
        rollback: bool,
        expected: Option<&str>,
    ) -> Result<()> {
        self.managed()?;
        let slot = if rollback { "previous" } else { "staged" };
        let next = self
            .slot(slot)?
            .with_context(|| format!("no {slot} release"))?;
        if let Some(id) = expected {
            ensure!(
                next.file_name().and_then(|n| n.to_str()) == Some(id),
                "Release selection changed. Refresh and confirm again."
            );
        }
        let version = pair(&next)?;
        ensure!(
            version == fs::read_to_string(next.join("version"))?,
            "release changed since staging"
        );
        if !rollback {
            compatible(&next)?;
        }
        let before = snapshot(&self.folder)?;
        if let Some((_, state)) = &before {
            preflight(&self.folder, state)?;
            println!(
                "Restarting {} sessions{}",
                active(state).count(),
                if operator_session(state).is_some() {
                    " and Operator"
                } else {
                    ""
                }
            );
        }
        // Convert the original flat installation through a byte-identical pair.
        if self.slot("current")?.is_none() {
            self.publish(&self.bin, "current", true)?;
        }
        let old = self.slot("current")?.context("missing current build")?;
        ensure!(old != next, "release is already active");
        if FILES.iter().any(|name| !self.bin.join(name).is_symlink()) {
            self.link_pair()?;
        }
        let saved = STATE
            .iter()
            .map(|name| {
                let path = self.folder.join(name);
                let data = if path.try_exists()? {
                    Some(fs::read(&path)?)
                } else {
                    None
                };
                Ok((path, data))
            })
            .collect::<Result<Vec<_>>>()?;
        if let Some((pid, _)) = &before {
            self.stop(Some(*pid))?;
        }
        let result = (|| -> Result<()> {
            // A saved Operator may be inactive and absent from the live session list.
            workspace::operator_reference(
                &self.folder,
                4787,
                version.split_whitespace().next() == Some("0.1.0"),
            )?;
            self.select("current", &next)?;
            if before.is_some() {
                self.start()?;
                let (pid, state) = snapshot(&self.folder)?.context("new service exited")?;
                ensure!(self.manager_pid()? == Some(pid), "unexpected service owner");
                if !rollback {
                    ensure!(
                        state["build"]["host"] == version && state["build"]["harnctl"] == version,
                        "unexpected host or harnctl after startup"
                    );
                }
            }
            Ok(())
        })();
        if let Err(failure) = result {
            eprintln!("Activation failed: {failure:#}. Restoring previous build.");
            if before.is_some() {
                self.deactivate()?;
                self.wait(false)?;
            }
            self.select("current", &old)?;
            for (path, data) in saved {
                if let Some(bytes) = data {
                    transport::save(&path, std::str::from_utf8(&bytes)?.trim_end())?;
                } else if path.try_exists()? {
                    fs::remove_file(path)?;
                }
            }
            if let Some((_, state)) = before {
                self.start()?;
                verify(&self.folder, &state)?;
            }
            return Err(failure.context("previous build restored"));
        }
        self.select("previous", &old)?;
        if !rollback {
            fs::remove_file(self.store().join("staged"))?;
        }
        self.collect()?;
        println!("Selected {version}");
        if let Some((_, state)) = before {
            verify(&self.folder, &state).context("build activated, session recovery incomplete")?;
        }
        Ok(())
    }
}
