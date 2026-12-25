use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::{Command, Stdio};

pub(super) struct Service {
    #[cfg(target_os = "macos")]
    home: PathBuf,
    folder: PathBuf,
    pub(super) bin: PathBuf,
    links: PathBuf,
    unit: PathBuf,
    name: String,
}

fn checked(cmd: &mut Command) -> Result<()> {
    ensure!(cmd.status()?.success(), "service command failed: {cmd:?}");
    Ok(())
}

impl Service {
    pub fn new(folder: &Path) -> Result<Self> {
        let home = home()?;
        #[cfg(target_os = "macos")]
        let (bin, unit, name) = (
            folder.join("bin"),
            home.join("Library/LaunchAgents/app.harnium.host.plist"),
            "app.harnium.host",
        );
        #[cfg(target_os = "linux")]
        let (bin, unit, name) = (
            home.join(".local/lib/harnium"),
            env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"))
                .join("systemd/user/harnium.service"),
            "harnium.service",
        );
        Ok(Self {
            #[cfg(target_os = "macos")]
            home: home.clone(),
            folder: folder.into(),
            bin,
            unit,
            name: name.into(),
            links: home.join(".local/bin"),
        })
    }
    fn check_paths(&self) -> Result<()> {
        for name in ["harnium", "harnium-host"] {
            let path = self.links.join(name);
            if path.symlink_metadata().is_ok() {
                ensure!(
                    fs::read_link(&path).ok() == Some(self.bin.join("harnium-host")),
                    "refusing to overwrite {}",
                    path.display()
                );
            }
        }
        if self.unit.try_exists()? {
            ensure!(
                !self.unit.is_symlink() && fs::read_to_string(&self.unit)?.contains("harnium-host"),
                "unrecognized service file"
            );
        }
        Ok(())
    }
    pub fn install(&self, source: &Path, service: bool, update: bool) -> Result<()> {
        self.check_paths()?;
        let previously_running = snapshot(&self.folder)?.is_some();
        let installed = self.bin.join("harnium-host");
        if update {
            ensure!(installed.is_file(), "install Harnium first")
        }
        if installed.exists() || self.bin.join("harnctl").exists() {
            ensure!(
                self.links.join("harnium-host").is_symlink(),
                "existing installation is not managed by Harnium"
            );
        }
        fs::create_dir_all(&self.bin)?;
        fs::create_dir_all(&self.links)?;
        let stage = tempfile::tempdir_in(&self.bin)?;
        let files = ["harnctl", "harnium-host"];
        for file in files {
            let src = source.join(file);
            ensure!(
                src.is_file() && src.metadata()?.permissions().mode() & 0o111 != 0,
                "missing executable {}",
                src.display()
            );
            let dst = stage.path().join(file);
            fs::copy(src, &dst)?;
            fs::set_permissions(&dst, fs::Permissions::from_mode(0o700))?;
            checked(Command::new(dst).arg("--help").stdout(Stdio::null()))?;
        }
        for file in files {
            fs::rename(stage.path().join(file), self.bin.join(file))?;
        }
        for name in ["harnium-host", "harnium"] {
            let path = self.links.join(name);
            if !path.is_symlink() {
                symlink(&installed, path)?
            }
        }
        println!("Installed {}", self.links.join("harnium").display());
        if service {
            fs::create_dir_all(self.unit.parent().unwrap())?;
            self.register()?;
            self.start()?;
        }
        if previously_running {
            println!("Host still running. Use harnium restart to activate the update.");
        }
        Ok(())
    }
    pub fn uninstall(&self) -> Result<()> {
        self.check_paths()?;
        ensure!(
            self.links.join("harnium-host").is_symlink(),
            "no managed installation"
        );
        if self.unit.exists() {
            #[cfg(target_os = "linux")]
            checked(Command::new("systemctl").args(["--user", "disable", &self.name]))?;
            fs::remove_file(&self.unit)?;
            #[cfg(target_os = "linux")]
            checked(Command::new("systemctl").args(["--user", "daemon-reload"]))?;
        }
        for file in [
            self.links.join("harnium"),
            self.links.join("harnium-host"),
            self.bin.join("harnctl"),
            self.bin.join("harnium-host"),
        ] {
            if file.is_symlink() || file.is_file() {
                fs::remove_file(file)?
            }
        }
        println!("Removed Harnium host. Kept {}", self.folder.display());
        Ok(())
    }
    fn wait(&self, running: bool) -> Result<()> {
        for _ in 0..150 {
            if running {
                if snapshot(&self.folder)?.is_some() {
                    return Ok(());
                }
            } else if let Ok(None) = snapshot(&self.folder)
                && fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.folder.join("host.lock"))?
                    .try_lock()
                    .is_ok()
                && self.manager_pid()?.unwrap_or(0) == 0
            {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(100));
        }
        bail!(
            "timed out waiting for host to {}",
            if running { "start" } else { "stop" }
        )
    }
    pub fn start(&self) -> Result<()> {
        self.check_paths()?;
        ensure!(
            self.unit.is_file(),
            "missing user service. Run harnium install"
        );
        if snapshot(&self.folder)?.is_none() {
            self.activate()?;
            self.wait(true)?;
        }
        diagnostics::status(&self.folder)?;
        Ok(())
    }
    pub fn stop(&self, pid: Option<u32>) -> Result<()> {
        self.check_paths()?;
        if self.unit.is_file() {
            ensure!(
                self.manager_pid()?.filter(|pid| *pid != 0) == pid,
                "running host does not match the installed user service"
            );
            self.deactivate()?;
            self.wait(false)?;
        } else {
            ensure!(pid.is_none(), "stop the foreground host first")
        }
        println!("Host stopped");
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl Service {
    fn domain(&self) -> String {
        format!("gui/{}", unsafe { libc::getuid() })
    }
    fn target(&self) -> String {
        format!("{}/{}", self.domain(), self.name)
    }
    fn register(&self) -> Result<()> {
        let home = &self.home;
        let data = json!({
            "Label":self.name,
            "ProgramArguments":[self.bin.join("harnium-host")],
            "EnvironmentVariables":{
                "HOME":home,
                "PATH":format!("{0}/.local/bin:{0}/bin:/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",home.display())
            },
            "RunAtLoad":true,"KeepAlive":{"SuccessfulExit":false},"ThrottleInterval":15,
            "StandardErrorPath":self.folder.join("host.log")
        });
        let mut file = tempfile::NamedTempFile::new_in(self.unit.parent().unwrap())?;
        writeln!(file, "{data}")?;
        checked(
            Command::new("/usr/bin/plutil")
                .args(["-convert", "xml1"])
                .arg(file.path()),
        )?;
        file.persist(&self.unit)?;
        Ok(())
    }
    fn job(&self) -> Result<Option<String>> {
        let out = Command::new("/bin/launchctl")
            .args(["print", &self.target()])
            .output()?;
        Ok(out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
    }
    fn manager_pid(&self) -> Result<Option<u32>> {
        Ok(self.job()?.and_then(|job| {
            job.lines()
                .find_map(|s| s.trim().strip_prefix("pid = ")?.parse().ok())
        }))
    }
    fn activate(&self) -> Result<()> {
        if self.job()?.is_some() {
            checked(Command::new("/bin/launchctl").args(["kickstart", &self.target()]))
        } else {
            checked(
                Command::new("/bin/launchctl")
                    .args(["bootstrap", &self.domain()])
                    .arg(&self.unit),
            )
        }
    }
    fn deactivate(&self) -> Result<()> {
        if self.job()?.is_some() {
            checked(Command::new("/bin/launchctl").args(["bootout", &self.target()]))?
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
impl Service {
    fn register(&self) -> Result<()> {
        transport::save(
            &self.unit,
            include_str!("../../../linux/harnium.service").trim_end(),
        )?;
        checked(Command::new("systemctl").args(["--user", "daemon-reload"]))?;
        checked(Command::new("systemctl").args(["--user", "enable", &self.name]))
    }
    fn manager_pid(&self) -> Result<Option<u32>> {
        let out = Command::new("systemctl")
            .args([
                "--user",
                "show",
                "--property=MainPID",
                "--value",
                &self.name,
            ])
            .output()?;
        ensure!(out.status.success(), "cannot query user service");
        Ok(String::from_utf8_lossy(&out.stdout).trim().parse().ok())
    }
    fn activate(&self) -> Result<()> {
        checked(Command::new("systemctl").args(["--user", "start", &self.name]))
    }
    fn deactivate(&self) -> Result<()> {
        checked(Command::new("systemctl").args(["--user", "stop", &self.name]))
    }
}

#[cfg(all(test, target_os = "macos"))]
#[path = "tests.rs"]
mod tests;
