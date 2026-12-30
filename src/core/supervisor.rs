use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

pub struct Supervisor<'a> {
    pub executable: PathBuf,
    pub output: Option<std::os::fd::BorrowedFd<'a>>,
}

#[derive(Clone, Copy)]
pub struct SupervisorSpec {
    pub internal_arg: &'static str,
    pub program: &'static str,
}

#[derive(Default)]
pub struct SupervisorOptions<'a> {
    pub current_dir: Option<&'a Path>,
    pub envs: &'a [(&'a str, &'a str)],
    pub stdin: Option<&'a [u8]>,
    pub timeout: Option<Duration>,
}

const TERM_GRACE: Duration = Duration::from_millis(250);
const SHUTDOWN_WAIT: Duration = Duration::from_millis(1500);
const SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

static SIG_PIPE_W: AtomicI32 = AtomicI32::new(-1);
static SIG_RECEIVED: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_term_signal(sig: libc::c_int) {
    SIG_RECEIVED.store(sig, Ordering::Relaxed);
    let fd = SIG_PIPE_W.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte = 1u8;
        // SAFETY: `write` is async-signal-safe and `fd` is non-blocking while installed.
        unsafe {
            let _ = libc::write(fd, (&raw const byte).cast(), 1);
        }
    }
}

struct SignalGuard {
    prev: [(libc::c_int, libc::sigaction, bool); 3],
    read_end: OwnedFd,
    _write_end: OwnedFd,
}

impl SignalGuard {
    fn install() -> std::io::Result<Self> {
        let (read_end, write_end) = cloexec_pipe()?;
        for fd in [read_end.as_raw_fd(), write_end.as_raw_fd()] {
            set_fd_flag(fd, libc::F_GETFL, libc::F_SETFL, libc::O_NONBLOCK)?;
        }
        SIG_RECEIVED.store(0, Ordering::SeqCst);
        SIG_PIPE_W.store(write_end.as_raw_fd(), Ordering::SeqCst);

        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = on_term_signal as *const () as usize;
        unsafe { libc::sigemptyset(&mut action.sa_mask) };
        let mut prev = [(0, unsafe { std::mem::zeroed::<libc::sigaction>() }, false); 3];
        for (idx, &sig) in SIGNALS.iter().enumerate() {
            let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
            if unsafe { libc::sigaction(sig, std::ptr::null(), &mut old) } != 0 {
                let err = std::io::Error::last_os_error();
                restore_signals(&prev[..idx]);
                SIG_PIPE_W.store(-1, Ordering::SeqCst);
                return Err(err);
            }
            if old.sa_sigaction == libc::SIG_IGN {
                prev[idx] = (sig, old, false);
                continue;
            }
            if unsafe { libc::sigaction(sig, &action, &mut old) } != 0 {
                let err = std::io::Error::last_os_error();
                restore_signals(&prev[..idx]);
                SIG_PIPE_W.store(-1, Ordering::SeqCst);
                return Err(err);
            }
            prev[idx] = (sig, old, true);
        }
        Ok(Self {
            prev,
            read_end,
            _write_end: write_end,
        })
    }
}

fn restore_signals(entries: &[(libc::c_int, libc::sigaction, bool)]) {
    for &(sig, ref old, installed) in entries {
        if installed {
            unsafe { libc::sigaction(sig, old, std::ptr::null_mut()) };
        }
    }
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        restore_signals(&self.prev);
        SIG_PIPE_W.store(-1, Ordering::SeqCst);
    }
}

fn set_fd_flag(
    fd: RawFd,
    get_cmd: libc::c_int,
    set_cmd: libc::c_int,
    flag: libc::c_int,
) -> std::io::Result<()> {
    let cur = unsafe { libc::fcntl(fd, get_cmd) };
    if cur < 0 || unsafe { libc::fcntl(fd, set_cmd, cur | flag) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn cloexec_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1 as RawFd; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let r = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let w = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    set_fd_flag(
        r.as_raw_fd(),
        libc::F_GETFD,
        libc::F_SETFD,
        libc::FD_CLOEXEC,
    )?;
    set_fd_flag(
        w.as_raw_fd(),
        libc::F_GETFD,
        libc::F_SETFD,
        libc::FD_CLOEXEC,
    )?;
    Ok((r, w))
}

fn dup_fd_above_stdio(fd: OwnedFd) -> std::io::Result<OwnedFd> {
    if fd.as_raw_fd() >= 3 {
        return Ok(fd);
    }
    let new_fd = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if new_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(new_fd) })
}

fn fd_is_disconnectable(fd: RawFd) -> bool {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return false;
    }
    matches!(st.st_mode & libc::S_IFMT, libc::S_IFIFO | libc::S_IFSOCK)
}

fn fd_disconnected_now(fd: RawFd) -> bool {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLERR | libc::POLLHUP,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
    rc > 0 && (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0
}

fn drain_nonblocking(
    fd: RawFd,
    mut on_bytes: impl FnMut(&[u8]) -> crate::core::Result<()>,
) -> crate::core::Result<bool> {
    let mut buf = [0u8; 8192];
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n > 0 {
            on_bytes(&buf[..n as usize])?;
        } else if n == 0 {
            return Ok(true);
        } else {
            let err = std::io::Error::last_os_error();
            match err.kind() {
                std::io::ErrorKind::Interrupted => continue,
                std::io::ErrorKind::WouldBlock => return Ok(false),
                _ => return Err(err.into()),
            }
        }
    }
}

struct SupervisorGuard {
    child: Option<Child>,
    life_w: Option<OwnedFd>,
}

impl SupervisorGuard {
    fn shutdown(&mut self) -> std::io::Result<ExitStatus> {
        drop(self.life_w.take());
        let mut child = self
            .child
            .take()
            .ok_or_else(|| std::io::Error::other("missing supervisor"))?;
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                return child.wait();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_normal(&mut self, deadline: Option<Instant>) -> std::io::Result<ExitStatus> {
        let Some(dl) = deadline else {
            let mut child = self
                .child
                .take()
                .ok_or_else(|| std::io::Error::other("missing supervisor"))?;
            let status = child.wait();
            drop(self.life_w.take());
            return status;
        };
        loop {
            let status = {
                let child = self
                    .child
                    .as_mut()
                    .ok_or_else(|| std::io::Error::other("missing supervisor"))?;
                child.try_wait()?
            };
            if let Some(status) = status {
                self.child = None;
                drop(self.life_w.take());
                return Ok(status);
            }
            if Instant::now() >= dl {
                let _ = self.shutdown();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "timed out",
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for SupervisorGuard {
    fn drop(&mut self) {
        if self.child.is_some() {
            let _ = self.shutdown();
        }
    }
}

pub fn drive_supervised(
    supervisor: &Supervisor<'_>,
    spec: &SupervisorSpec,
    native_args: &[String],
    on_stdout: impl FnMut(&[u8]) -> crate::core::Result<()>,
) -> crate::core::Result<(ExitStatus, String)> {
    drive_supervised_with(
        supervisor,
        spec,
        native_args,
        SupervisorOptions::default(),
        on_stdout,
    )
}

pub fn drive_supervised_with(
    supervisor: &Supervisor<'_>,
    spec: &SupervisorSpec,
    native_args: &[String],
    opts: SupervisorOptions<'_>,
    mut on_stdout: impl FnMut(&[u8]) -> crate::core::Result<()>,
) -> crate::core::Result<(ExitStatus, String)> {
    let monitored_out = supervisor
        .output
        .as_ref()
        .map(AsRawFd::as_raw_fd)
        .filter(|&fd| fd_is_disconnectable(fd));
    if monitored_out.is_some_and(fd_disconnected_now) {
        return Err("stdout disconnected".into());
    }
    let sig_guard = SignalGuard::install()?;
    if SIG_RECEIVED.load(Ordering::Acquire) != 0 {
        return Err("terminated by signal".into());
    }
    let (life_r, life_w) = cloexec_pipe()?;
    let stdin_pipe = if opts.stdin.is_some() {
        let (r, w) = cloexec_pipe()?;
        Some((dup_fd_above_stdio(r)?, w))
    } else {
        None
    };

    let mut cmd = Command::new(&supervisor.executable);
    cmd.arg(spec.internal_arg);
    if let Some((ref in_r, _)) = stdin_pipe {
        cmd.arg(format!("--stdin-fd={}", in_r.as_raw_fd()));
    }
    cmd.arg(std::process::id().to_string())
        .args(native_args)
        .stdin(Stdio::from(life_r))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = opts.current_dir {
        cmd.current_dir(dir);
    }
    for &(key, val) in opts.envs {
        cmd.env(key, val);
    }
    if let Some((ref in_r, _)) = stdin_pipe {
        let in_r_raw = in_r.as_raw_fd();
        // SAFETY: `fcntl(in_r_raw, F_SETFD, 0)` is async-signal-safe and clears
        // `FD_CLOEXEC` on our dedicated read pipe end right before `exec`.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fcntl(in_r_raw, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    let sup = cmd.spawn()?;
    let stdin_writer_fd = stdin_pipe.map(|(in_r, in_w)| {
        drop(in_r);
        in_w
    });
    let mut guard = SupervisorGuard {
        child: Some(sup),
        life_w: Some(life_w),
    };
    let sup_child = guard.child.as_mut().ok_or("missing supervisor")?;
    let sup_out = sup_child.stdout.take().ok_or("missing supervisor stdout")?;
    let sup_err = sup_child.stderr.take().ok_or("missing supervisor stderr")?;
    set_fd_flag(
        sup_out.as_raw_fd(),
        libc::F_GETFL,
        libc::F_SETFL,
        libc::O_NONBLOCK,
    )?;
    set_fd_flag(
        sup_err.as_raw_fd(),
        libc::F_GETFL,
        libc::F_SETFL,
        libc::O_NONBLOCK,
    )?;
    let stdin_writer = match (stdin_writer_fd, opts.stdin) {
        (Some(in_w), Some(bytes)) => {
            let owned = bytes.to_vec();
            Some(std::thread::spawn(move || {
                let mut file = std::fs::File::from(in_w);
                let _ = file.write_all(&owned);
            }))
        }
        _ => None,
    };

    let deadline = opts.timeout.map(|d| Instant::now() + d);
    let (mut out_eof, mut err_eof) = (false, false);
    let mut stderr_buf = Vec::new();
    let mut abort_err: Option<Box<dyn std::error::Error>> = None;

    while !out_eof || !err_eof {
        let mut pfds = [libc::pollfd {
            fd: -1,
            events: 0,
            revents: 0,
        }; 4];
        let mut n = 0usize;
        let mut push = |fd: RawFd, events: libc::c_short| {
            let idx = n;
            pfds[n] = libc::pollfd {
                fd,
                events,
                revents: 0,
            };
            n += 1;
            idx
        };
        let out_idx = (!out_eof).then(|| push(sup_out.as_raw_fd(), libc::POLLIN));
        let err_idx = (!err_eof).then(|| push(sup_err.as_raw_fd(), libc::POLLIN));
        let sig_idx = push(sig_guard.read_end.as_raw_fd(), libc::POLLIN);
        let stdout_idx = monitored_out.map(|fd| push(fd, libc::POLLERR | libc::POLLHUP));

        let poll_timeout_ms = match deadline {
            Some(dl) => {
                let rem = dl.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    abort_err = Some("timed out".into());
                    break;
                }
                rem.as_millis().min(i32::MAX as u128).max(1) as libc::c_int
            }
            None => -1,
        };
        let poll_rc = unsafe { libc::poll(pfds.as_mut_ptr(), n as libc::nfds_t, poll_timeout_ms) };
        if poll_rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            abort_err = Some(err.into());
            break;
        }
        if poll_rc == 0 {
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                abort_err = Some("timed out".into());
                break;
            }
            continue;
        }
        if pfds[sig_idx].revents & libc::POLLIN != 0 || SIG_RECEIVED.load(Ordering::Acquire) != 0 {
            abort_err = Some(
                format!(
                    "terminated by signal {}",
                    SIG_RECEIVED.load(Ordering::Relaxed)
                )
                .into(),
            );
            break;
        }
        if stdout_idx.is_some_and(|i| {
            pfds[i].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0
        }) {
            abort_err = Some("stdout disconnected".into());
            break;
        }
        if err_idx
            .is_some_and(|i| pfds[i].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0)
        {
            match drain_nonblocking(sup_err.as_raw_fd(), |b| {
                stderr_buf.extend_from_slice(b);
                Ok(())
            }) {
                Ok(eof) => err_eof = eof,
                Err(e) => {
                    abort_err = Some(e);
                    break;
                }
            }
        }
        if out_idx
            .is_some_and(|i| pfds[i].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0)
        {
            match drain_nonblocking(sup_out.as_raw_fd(), &mut on_stdout) {
                Ok(eof) => out_eof = eof,
                Err(e) => {
                    abort_err = Some(e);
                    break;
                }
            }
        }
    }

    if let Some(err) = abort_err {
        let _ = guard.shutdown();
        if let Some(handle) = stdin_writer {
            let _ = handle.join();
        }
        return Err(err);
    }
    let status = guard.wait_normal(deadline);
    if let Some(handle) = stdin_writer {
        let _ = handle.join();
    }
    let status = status.map_err(|err| {
        if err.kind() == std::io::ErrorKind::TimedOut {
            Box::<dyn std::error::Error>::from("timed out")
        } else {
            err.into()
        }
    })?;
    Ok((status, String::from_utf8_lossy(&stderr_buf).into_owned()))
}

fn life_pipe_closed() -> bool {
    let mut pfd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
    if rc < 0 {
        return std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR);
    }
    if pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
        return true;
    }
    if pfd.revents & libc::POLLIN != 0 {
        let mut b = [0u8; 1];
        let n = unsafe { libc::read(libc::STDIN_FILENO, b.as_mut_ptr().cast(), 1) };
        if n == 0 {
            return true;
        }
        if n < 0 {
            let kind = std::io::Error::last_os_error().kind();
            return !matches!(
                kind,
                std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock
            );
        }
    }
    false
}

fn parent_lost(expected_ppid: libc::pid_t) -> bool {
    let ppid = unsafe { libc::getppid() };
    ppid != expected_ppid || life_pipe_closed() || SIG_RECEIVED.load(Ordering::Acquire) != 0
}

fn redirect_stdio_to_devnull() {
    let fd = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY) };
    if fd >= 0 {
        unsafe {
            let _ = libc::dup2(fd, libc::STDOUT_FILENO);
            let _ = libc::dup2(fd, libc::STDERR_FILENO);
            if fd > libc::STDERR_FILENO {
                libc::close(fd);
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn child_exited_nowait(pid: libc::pid_t) -> bool {
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if rc < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        return info.si_pid == pid;
    }
}

#[cfg(target_os = "macos")]
fn group_or_child_live(pid: libc::pid_t) -> bool {
    // On Darwin, `killpg(pid, 0) == 0` stays true while either the group leader or any
    // same-group descendant is alive, even after the leader dies and becomes a zombie.
    unsafe { libc::killpg(pid, 0) == 0 || !child_exited_nowait(pid) }
}

#[cfg(not(target_os = "macos"))]
fn group_or_child_live(_pid: libc::pid_t) -> bool {
    // Keep the child unreaped through TERM_GRACE so `SIGKILL` still reaches same-group
    // descendants even if the leader dies on `SIGTERM`.
    true
}

struct OwnedChild {
    child: Child,
    reaped: bool,
}

impl OwnedChild {
    fn new(child: Child) -> Self {
        Self {
            child,
            reaped: false,
        }
    }

    fn pid(&self) -> libc::pid_t {
        self.child.id() as libc::pid_t
    }

    fn wait_exit_code(&mut self) -> ExitCode {
        if self.reaped {
            return ExitCode::FAILURE;
        }
        self.reaped = true;
        match self.child.wait() {
            Ok(status) => exit_code_from_status(status),
            Err(_) => ExitCode::FAILURE,
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        if self.reaped {
            return Ok(None);
        }
        let res = self.child.try_wait();
        if let Ok(Some(_)) = res {
            self.reaped = true;
        }
        res
    }

    fn terminate_group(&mut self) {
        if self.reaped {
            return;
        }
        let pid = self.pid();
        if pid <= 1 {
            self.reaped = true;
            let _ = self.child.wait();
            return;
        }
        // SAFETY: `pid > 1` is our unreaped direct child and its own process group leader.
        unsafe {
            if libc::killpg(pid, libc::SIGTERM) != 0 {
                let _ = libc::kill(pid, libc::SIGTERM);
            }
        }
        let deadline = Instant::now() + TERM_GRACE;
        while group_or_child_live(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(15));
        }
        if group_or_child_live(pid) {
            // SAFETY: `self.child` is still unreaped (`!self.reaped`), so `pid` / `pgid == pid`
            // cannot have been reused, even if the leader itself already died on `SIGTERM`.
            unsafe {
                if libc::killpg(pid, libc::SIGKILL) != 0 {
                    let _ = libc::kill(pid, libc::SIGKILL);
                }
            }
        }
        self.reaped = true;
        let _ = self.child.wait();
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if !self.reaped {
            self.terminate_group();
        }
    }
}

fn exit_code_from_status(status: ExitStatus) -> ExitCode {
    status.code().map_or_else(
        || {
            status.signal().map_or(ExitCode::FAILURE, |s| {
                ExitCode::from(((128 + s) & 0xff) as u8)
            })
        },
        |c| ExitCode::from((c & 0xff) as u8),
    )
}

#[cfg(target_os = "macos")]
fn kevent_make(ident: usize, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    libc::kevent {
        ident,
        filter,
        flags,
        fflags,
        data: 0,
        udata: std::ptr::null_mut(),
    }
}

#[cfg(target_os = "macos")]
fn create_cloexec_kqueue() -> std::io::Result<OwnedFd> {
    let kq_raw = unsafe { libc::kqueue() };
    if kq_raw < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let kq = unsafe { OwnedFd::from_raw_fd(kq_raw) };
    set_fd_flag(
        kq.as_raw_fd(),
        libc::F_GETFD,
        libc::F_SETFD,
        libc::FD_CLOEXEC,
    )?;
    Ok(kq)
}

#[cfg(target_os = "macos")]
fn monitor_macos(
    kq: OwnedFd,
    expected_ppid: libc::pid_t,
    sig_guard: &SignalGuard,
    child: &mut OwnedChild,
) -> ExitCode {
    let child_pid = child.pid();
    let add = libc::EV_ADD | libc::EV_ENABLE | libc::EV_RECEIPT;
    let changes = [
        kevent_make(libc::STDIN_FILENO as usize, libc::EVFILT_READ, add, 0),
        kevent_make(
            sig_guard.read_end.as_raw_fd() as usize,
            libc::EVFILT_READ,
            add,
            0,
        ),
        kevent_make(
            expected_ppid as usize,
            libc::EVFILT_PROC,
            add,
            libc::NOTE_EXIT,
        ),
        kevent_make(child_pid as usize, libc::EVFILT_PROC, add, libc::NOTE_EXIT),
    ];
    let mut events = [kevent_make(0, 0, 0, 0); 4];
    let reg_n = loop {
        let rc = unsafe {
            libc::kevent(
                kq.as_raw_fd(),
                changes.as_ptr(),
                4,
                events.as_mut_ptr(),
                4,
                std::ptr::null(),
            )
        };
        if rc < 0
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            && !parent_lost(expected_ppid)
        {
            continue;
        }
        break rc;
    };
    if reg_n < 0 {
        let err = std::io::Error::last_os_error();
        let _ = writeln!(
            std::io::stderr(),
            "harnctl: kevent registration failed: {err}"
        );
        redirect_stdio_to_devnull();
        child.terminate_group();
        return ExitCode::FAILURE;
    }
    redirect_stdio_to_devnull();

    if parent_lost(expected_ppid) {
        child.terminate_group();
        return ExitCode::FAILURE;
    }
    let reg_events = &events[..reg_n as usize];
    let mut child_esrch = false;
    for ev in reg_events {
        if ev.flags & libc::EV_ERROR != 0 && ev.data != 0 {
            if ev.ident == child_pid as usize && ev.data == libc::ESRCH as isize {
                child_esrch = true;
                continue;
            }
            child.terminate_group();
            return ExitCode::FAILURE;
        }
    }
    if child_esrch {
        return child.wait_exit_code();
    }

    loop {
        let n = unsafe {
            libc::kevent(
                kq.as_raw_fd(),
                std::ptr::null(),
                0,
                events.as_mut_ptr(),
                4,
                std::ptr::null(),
            )
        };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                && !parent_lost(expected_ppid)
            {
                continue;
            }
            child.terminate_group();
            return ExitCode::FAILURE;
        }
        let batch = &events[..n as usize];
        let abort = batch.iter().any(|ev| {
            (ev.filter == libc::EVFILT_PROC && ev.ident == expected_ppid as usize)
                || (ev.filter == libc::EVFILT_READ
                    && ev.ident == sig_guard.read_end.as_raw_fd() as usize)
                || (ev.filter == libc::EVFILT_READ
                    && ev.ident == libc::STDIN_FILENO as usize
                    && (ev.flags & libc::EV_EOF != 0 || life_pipe_closed()))
        }) || parent_lost(expected_ppid);
        if abort {
            child.terminate_group();
            return ExitCode::FAILURE;
        }
        if batch
            .iter()
            .any(|ev| ev.filter == libc::EVFILT_PROC && ev.ident == child_pid as usize)
        {
            return child.wait_exit_code();
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod child_signal {
    use super::{cloexec_pipe, set_fd_flag};
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::sync::atomic::{AtomicI32, Ordering};

    static CHLD_PIPE_W: AtomicI32 = AtomicI32::new(-1);

    extern "C" fn on_sigchld(_sig: libc::c_int) {
        let fd = CHLD_PIPE_W.load(Ordering::Relaxed);
        if fd >= 0 {
            let byte = 1u8;
            // SAFETY: `write` is async-signal-safe and `fd` is non-blocking while installed.
            unsafe {
                let _ = libc::write(fd, (&raw const byte).cast(), 1);
            }
        }
    }

    pub(super) struct ChildSignalGuard {
        prev: libc::sigaction,
        pub(super) read_end: OwnedFd,
        _write_end: OwnedFd,
    }

    impl ChildSignalGuard {
        pub(super) fn install() -> std::io::Result<Self> {
            let (read_end, write_end) = cloexec_pipe()?;
            for fd in [read_end.as_raw_fd(), write_end.as_raw_fd()] {
                set_fd_flag(fd, libc::F_GETFL, libc::F_SETFL, libc::O_NONBLOCK)?;
            }
            CHLD_PIPE_W.store(write_end.as_raw_fd(), Ordering::SeqCst);

            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = on_sigchld as *const () as usize;
            unsafe { libc::sigemptyset(&mut action.sa_mask) };
            let mut prev: libc::sigaction = unsafe { std::mem::zeroed() };
            if unsafe { libc::sigaction(libc::SIGCHLD, &action, &mut prev) } != 0 {
                let err = std::io::Error::last_os_error();
                CHLD_PIPE_W.store(-1, Ordering::SeqCst);
                return Err(err);
            }
            Ok(Self {
                prev,
                read_end,
                _write_end: write_end,
            })
        }
    }

    impl Drop for ChildSignalGuard {
        fn drop(&mut self) {
            unsafe {
                libc::sigaction(libc::SIGCHLD, &self.prev, std::ptr::null_mut());
            }
            CHLD_PIPE_W.store(-1, Ordering::SeqCst);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn monitor_poll(
    expected_ppid: libc::pid_t,
    sig_guard: &SignalGuard,
    chld_guard: &child_signal::ChildSignalGuard,
    child: &mut OwnedChild,
) -> ExitCode {
    redirect_stdio_to_devnull();
    if parent_lost(expected_ppid) {
        child.terminate_group();
        return ExitCode::FAILURE;
    }

    loop {
        let mut pfds = [
            libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: sig_guard.read_end.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: chld_guard.read_end.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, 250) };
        if rc < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                && !parent_lost(expected_ppid)
            {
                continue;
            }
            child.terminate_group();
            return ExitCode::FAILURE;
        }
        let life_lost = pfds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0
            || (pfds[0].revents & libc::POLLIN != 0 && life_pipe_closed());
        let sig_fired = pfds[1].revents & libc::POLLIN != 0;
        if life_lost || sig_fired || parent_lost(expected_ppid) {
            child.terminate_group();
            return ExitCode::FAILURE;
        }
        if pfds[2].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0 {
            let _ = drain_nonblocking(chld_guard.read_end.as_raw_fd(), |_| Ok(()));
        }
        match child.try_wait() {
            Ok(Some(status)) => return exit_code_from_status(status),
            Ok(None) => {}
            Err(_) => {
                child.terminate_group();
                return ExitCode::FAILURE;
            }
        }
    }
}

pub fn maybe_run(specs: &[SupervisorSpec]) -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next()?;
    let spec = specs
        .iter()
        .find(|spec| first.as_os_str() == OsStr::new(spec.internal_arg))?;
    Some(run_supervisor(spec.program, args.collect()))
}

fn parse_stdin_fd(args: &[OsString]) -> std::result::Result<(Option<OwnedFd>, &[OsString]), ()> {
    let Some(first) = args.first().and_then(|s| s.to_str()) else {
        return Ok((None, args));
    };
    let Some(raw_fd) = first.strip_prefix("--stdin-fd=") else {
        return Ok((None, args));
    };
    let fd: RawFd = raw_fd.parse().map_err(|_| ())?;
    if fd < 3 || unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err(());
    }
    // SAFETY: `fd` was verified open above and transferred exclusively from `drive_supervised_with`.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    set_fd_flag(
        owned.as_raw_fd(),
        libc::F_GETFD,
        libc::F_SETFD,
        libc::FD_CLOEXEC,
    )
    .map_err(|_| ())?;
    Ok((Some(owned), &args[1..]))
}

fn run_supervisor(program: &str, args: Vec<OsString>) -> ExitCode {
    let Ok((child_stdin, rest)) = parse_stdin_fd(&args) else {
        return ExitCode::FAILURE;
    };
    let Some((ppid_raw, native_args)) = rest.split_first() else {
        return ExitCode::FAILURE;
    };
    let Some(ppid_str) = ppid_raw.to_str() else {
        return ExitCode::FAILURE;
    };
    let Ok(expected_ppid) = ppid_str.parse::<libc::pid_t>() else {
        return ExitCode::FAILURE;
    };
    if expected_ppid <= 1 || native_args.is_empty() {
        return ExitCode::FAILURE;
    }
    let _ = set_fd_flag(
        libc::STDIN_FILENO,
        libc::F_GETFD,
        libc::F_SETFD,
        libc::FD_CLOEXEC,
    );
    let Ok(sig_guard) = SignalGuard::install() else {
        return ExitCode::FAILURE;
    };

    #[cfg(target_os = "macos")]
    let monitor = match create_cloexec_kqueue() {
        Ok(kq) => kq,
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "harnctl: kqueue setup failed: {err}");
            return ExitCode::FAILURE;
        }
    };
    #[cfg(not(target_os = "macos"))]
    let monitor = match child_signal::ChildSignalGuard::install() {
        Ok(guard) => guard,
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "harnctl: SIGCHLD setup failed: {err}");
            return ExitCode::FAILURE;
        }
    };

    if parent_lost(expected_ppid) {
        return ExitCode::FAILURE;
    }

    let stdin_cfg = match child_stdin {
        Some(fd) => Stdio::from(fd),
        None => Stdio::null(),
    };
    let mut cmd = Command::new(program);
    cmd.args(native_args)
        .stdin(stdin_cfg)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    // SAFETY: `pre_exec` only calls async-signal-safe `setpgid(0, 0)`.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            let _ = writeln!(
                std::io::stderr(),
                "harnctl: failed to spawn {program}: {err}"
            );
            return ExitCode::FAILURE;
        }
    };
    let mut child = OwnedChild::new(child);

    #[cfg(target_os = "macos")]
    {
        monitor_macos(monitor, expected_ppid, &sig_guard, &mut child)
    }
    #[cfg(not(target_os = "macos"))]
    {
        monitor_poll(expected_ppid, &sig_guard, &monitor, &mut child)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn supervisor_fails_closed_before_spawn_on_invalid_or_dead_parent() {
        for program in ["claude", "codex"] {
            assert_eq!(run_supervisor(program, vec![]), ExitCode::FAILURE);
            assert_eq!(
                run_supervisor(program, os_args(&["1", "arg"])),
                ExitCode::FAILURE
            );
            assert_eq!(
                run_supervisor(program, os_args(&["999999"])),
                ExitCode::FAILURE
            );
            // Mismatched expected_ppid simulates parent death before spawn without invoking target.
            let wrong_ppid = unsafe { libc::getppid() } + 1;
            assert_eq!(
                run_supervisor(program, os_args(&[&wrong_ppid.to_string(), "arg", "hi"])),
                ExitCode::FAILURE
            );
            // Invalid or closed --stdin-fd fails closed before spawn.
            for bad_fd in ["--stdin-fd=abc", "--stdin-fd=0", "--stdin-fd=999999"] {
                assert_eq!(
                    run_supervisor(
                        program,
                        os_args(&[bad_fd, &wrong_ppid.to_string(), "arg"])
                    ),
                    ExitCode::FAILURE
                );
            }
        }
    }

    #[test]
    fn terminate_group_kills_stubborn_same_group_descendant_when_leader_dies_on_sigterm() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            r#"(/bin/sh -c "trap '' TERM; exec sleep 30") & echo $!; wait"#,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut proc = cmd.spawn().expect("spawn test shell");
        let stdout = proc.stdout.take().expect("stdout pipe");
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .expect("read descendant pid");
        let desc_pid: libc::pid_t = line.trim().parse().expect("valid descendant pid");

        let mut owned = OwnedChild::new(proc);
        // Give the background descendant a moment to install `trap '' TERM` before SIGTERM.
        std::thread::sleep(Duration::from_millis(80));
        owned.terminate_group();

        assert!(owned.reaped, "leader must be reaped after terminate_group");
        // Calling terminate_group after reaping must be a safe no-op.
        owned.terminate_group();

        // Descendant must not survive in the process table after terminate_group returns.
        let mut alive = false;
        for _ in 0..20 {
            let rc = unsafe { libc::kill(desc_pid, 0) };
            if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                alive = false;
                break;
            }
            alive = true;
            std::thread::sleep(Duration::from_millis(20));
        }
        if alive {
            unsafe {
                let _ = libc::kill(desc_pid, libc::SIGKILL);
            }
        }
        assert!(
            !alive,
            "same-group descendant {desc_pid} survived leader SIGTERM"
        );
    }

    #[test]
    fn terminate_group_after_wait_is_noop() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut owned = OwnedChild::new(cmd.spawn().expect("spawn exit 0"));
        assert_eq!(owned.wait_exit_code(), ExitCode::SUCCESS);
        assert!(owned.reaped);
        owned.terminate_group();
    }
}
