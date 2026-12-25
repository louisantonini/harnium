use crate::*;
use screen::Size;
use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{net::UnixListener, process::CommandExt},
    },
    process::{Command, Stdio},
    sync::mpsc::SyncSender,
};
fn dimensions(size: Size) -> libc::winsize {
    libc::winsize {
        ws_row: size.1,
        ws_col: size.0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

pub struct Pty {
    pub pid: i32,
    master: File,
    writer: SyncSender<Vec<u8>>,
    alive: Arc<AtomicBool>,
    _status: Option<Status>,
}
impl Pty {
    pub fn directory(&self) -> Option<PathBuf> {
        if !self.alive.load(Ordering::Acquire) {
            return None;
        }
        #[cfg(target_os = "macos")]
        {
            use std::{ffi::OsStr, mem::MaybeUninit, os::unix::ffi::OsStrExt};
            let mut paths = MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
            let size = size_of::<libc::proc_vnodepathinfo>() as i32;
            // Read the controlling process without spawning lsof on each redraw.
            let got = unsafe {
                libc::proc_pidinfo(
                    self.pid,
                    libc::PROC_PIDVNODEPATHINFO,
                    0,
                    paths.as_mut_ptr().cast(),
                    size,
                )
            };
            if got != size {
                return None;
            }
            let raw = unsafe { paths.assume_init() }.pvi_cdir.vip_path;
            let bytes = raw
                .into_iter()
                .flatten()
                .take_while(|c| *c != 0)
                .map(|c| c as u8)
                .collect::<Vec<_>>();
            if bytes.first() != Some(&b'/') {
                return None;
            }
            Some(PathBuf::from(OsStr::from_bytes(&bytes)))
        }
        #[cfg(target_os = "linux")]
        {
            fs::read_link(format!("/proc/{}/cwd", self.pid)).ok()
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            None
        }
    }

    pub fn start(mut cmd: Command, id: &str, status: Option<Status>, bus: Bus) -> Result<Self> {
        let (mut master, mut slave) = (-1, -1);
        // The slave becomes the controlling terminal in the new session, never in the host.
        let mut size = dimensions(Size(80, 24));
        if unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        for fd in [&master, &slave] {
            if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        cmd.stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(Stdio::from(slave));
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut reader = master.try_clone()?;
        let mut writer = master.try_clone()?;
        let mut child = cmd.spawn()?;
        let pid = child.id() as i32;
        let (send, recv) = std::sync::mpsc::sync_channel::<Vec<u8>>(128);
        thread::spawn(move || {
            for data in recv {
                if writer.write_all(&data).is_err() {
                    break;
                }
            }
        });
        let name = id.to_owned();
        let alive = Arc::new(AtomicBool::new(true));
        let flag = alive.clone();
        let reader_bus = bus.clone();
        let reader_id = name.clone();
        let drain = thread::spawn(move || {
            let mut buf = [0; 16384];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if reader_bus
                            .send(Event::Output(reader_id.clone(), buf[..n].to_vec()))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });
        thread::spawn(move || {
            let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(1);
            flag.store(false, Ordering::Release);
            // Drain bytes already emitted, even on a short-lived command.
            for _ in 0..50 {
                if drain.is_finished() {
                    break;
                }
                thread::sleep(Duration::from_millis(5))
            }
            let _ = bus.send(Event::Exit(name, code));
        });
        Ok(Self {
            pid,
            master,
            writer: send,
            alive,
            _status: status,
        })
    }
    pub fn input(&self, data: Vec<u8>) -> Result<()> {
        self.writer
            .try_send(data)
            .map_err(|_| anyhow!("terminal input queue full or closed"))
    }
    pub fn resize(&self, size: Size) -> Result<()> {
        if unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &dimensions(size)) } < 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
}
impl Drop for Pty {
    fn drop(&mut self) {
        if self.alive.load(Ordering::Acquire) {
            unsafe {
                libc::kill(-self.pid, libc::SIGHUP);
            }
            let pid = self.pid;
            let alive = self.alive.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_secs(2));
                if alive.load(Ordering::Acquire) {
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                }
            });
        }
    }
}

pub struct Status {
    dir: tempfile::TempDir,
    done: Arc<AtomicBool>,
}
impl Status {
    pub fn directory(&self) -> &Path {
        self.dir.path()
    }
    pub fn path(&self) -> PathBuf {
        self.dir.path().join("s")
    }
    pub fn new(id: String, bus: Bus) -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("harnium-status-")
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let done = Arc::new(AtomicBool::new(false));
        let listener = UnixListener::bind(dir.path().join("s"))?;
        let flag = done.clone();
        thread::spawn(move || {
            for s in listener.incoming().flatten() {
                if flag.load(Ordering::Acquire) {
                    break;
                }
                let _ = s.set_read_timeout(Some(Duration::from_millis(1500)));
                let mut msg = vec![];
                if s.take(16385).read_to_end(&mut msg).is_ok()
                    && msg.len() <= 16384
                    && let Ok(v) = serde_json::from_slice(&msg)
                {
                    let _ = bus.send(Event::Status(id.clone(), v));
                }
            }
        });
        Ok(Self { dir, done })
    }
}
impl Drop for Status {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
        let _ = std::os::unix::net::UnixStream::connect(self.path());
    }
}
