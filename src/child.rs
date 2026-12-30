//! Shared subprocess I/O and shutdown for stdio transports.
use std::process::{Child, ExitStatus};
use std::time::{Duration, Instant};

pub(crate) fn poll_readable_until(fd: i32, deadline: Instant) -> std::io::Result<bool> {
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(false);
        };
        let timeout_ms = remaining.as_millis().max(1).min(i32::MAX as u128) as libc::c_int;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid single-element pollfd struct for the duration of `poll`.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if rc == 0 {
            return Ok(false);
        }
        if pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            return Ok(true);
        }
    }
}

pub(crate) fn wait_with_timeout(
    child: &mut Child,
    timeout: Duration,
) -> std::io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(None);
        };
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

pub(crate) fn terminate_and_reap(child: &mut Child, budget: Duration) {
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: sending SIGTERM to our own still-unreaped direct child PID.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        let term_grace = budget.min(Duration::from_millis(250));
        if matches!(wait_with_timeout(child, term_grace), Ok(Some(_))) {
            return;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Reap a dropped transport after its pipes have been closed.
pub(crate) fn reap_on_drop(child: &mut Child, timeout: Duration) {
    let grace = timeout.min(Duration::from_millis(200));
    if !matches!(wait_with_timeout(child, grace), Ok(Some(_))) {
        terminate_and_reap(child, grace);
    }
}
