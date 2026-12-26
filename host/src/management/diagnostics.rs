use super::*;
use std::{
    ffi::CStr,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpStream},
    os::unix::fs::PermissionsExt,
};

pub fn status(folder: &Path) -> Result<Option<Value>> {
    Service::new(folder)?.report_releases()?;
    let Some((pid, state)) = snapshot(folder)? else {
        println!("Host          stopped");
        return Ok(None);
    };
    println!(
        "Host          running (PID {pid})\nSessions      {} active\nOperator      {}",
        active(&state).count(),
        if operator_session(&state).is_some() {
            "active"
        } else {
            "inactive"
        }
    );
    println!(
        "Running build {}",
        state["build"]["host"].as_str().unwrap_or("unavailable")
    );
    println!("Protocol      {}", state["protocolVersion"]);
    Ok(Some(state))
}

fn addresses() -> Result<Vec<IpAddr>> {
    let mut list = std::ptr::null_mut();
    let mut result = vec![];
    // getifaddrs owns the linked list until freeifaddrs. Inspect only matching socket families.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut current = list;
        while let Some(item) = current.as_ref() {
            current = item.ifa_next;
            if item.ifa_flags & libc::IFF_UP as u32 == 0 || item.ifa_addr.is_null() {
                continue;
            }
            let ip = match (*item.ifa_addr).sa_family as i32 {
                libc::AF_INET => IpAddr::V4(Ipv4Addr::from(
                    (*item.ifa_addr.cast::<libc::sockaddr_in>())
                        .sin_addr
                        .s_addr
                        .to_ne_bytes(),
                )),
                libc::AF_INET6 => IpAddr::V6(Ipv6Addr::from(
                    (*item.ifa_addr.cast::<libc::sockaddr_in6>())
                        .sin6_addr
                        .s6_addr,
                )),
                _ => continue,
            };
            if !ip.is_loopback()
                && !ip.is_unspecified()
                && !matches!(ip,IpAddr::V6(v) if v.is_unicast_link_local())
            {
                result.push(ip)
            }
        }
        libc::freeifaddrs(list);
    }
    result.sort();
    result.dedup();
    Ok(result)
}
pub fn access(as_json: bool) -> Result<()> {
    let username = unsafe {
        let pw = libc::getpwuid(libc::getuid());
        ensure!(!pw.is_null(), "no account");
        CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned()
    };
    let hostname = hostname::get()?.to_string_lossy().into_owned();
    let open = ["127.0.0.1:22", "[::1]:22"].iter().any(|a| {
        TcpStream::connect_timeout(&a.parse().unwrap(), Duration::from_millis(300)).is_ok()
    });
    let addresses: Vec<_> = addresses()?.iter().map(ToString::to_string).collect();
    let status = tailscale::status(&AtomicBool::new(false)).unwrap_or(Value::Null);
    let state = status["BackendState"].as_str().unwrap_or("unavailable");
    let dns = (state == "Running")
        .then(|| text(&status["Self"], "DNSName").trim_end_matches('.'))
        .filter(|name| !name.is_empty());
    if as_json {
        let bridge = home()?.join(".local/bin/harnium-host");
        let executable = bridge
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
        println!(
            "{}",
            json!({
                "account":username, "hostname":hostname, "addresses":addresses,
                "loopbackPort22":open, "sshBridgeExecutable":executable,
                "tailscale":{"state":state,"dnsName":dns}
            })
        );
    } else {
        println!("Account       {username}\nHost name     {hostname}");
        println!(
            "Local port 22 {}",
            if open {
                "accepting connections"
            } else {
                "not reachable"
            }
        );
        for ip in addresses {
            println!("Address       {ip}");
        }
        println!("Tailscale     {}", dns.unwrap_or(state));
    }
    Ok(())
}
pub fn doctor(folder: &Path) -> Result<()> {
    let running = status(folder)?;
    let installed = Service::new(folder)?.bin.join("harnium-host");
    let build = binary_build(&installed, "harnium");
    println!(
        "Installed     {}",
        build.as_deref().unwrap_or("unavailable")
    );
    if let (Some(active), Some(staged)) = (
        running.as_ref().and_then(|s| s["build"]["host"].as_str()),
        build.as_deref(),
    ) && active != staged
    {
        println!("Running and installed builds differ. Restart to use the installed host.");
    }
    let ctl = launch::ctl()?;
    let ok = ctl
        .metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    println!(
        "harnctl       {} ({})",
        ctl.display(),
        if ok {
            binary_build(&ctl, "harnctl").unwrap_or_else(|| "version unavailable".into())
        } else {
            "missing or not executable".to_string()
        }
    );
    access(false)?;
    println!("Optional clients in this environment");
    for h in harnium::harnesses::HARNESSES {
        let mut probe = std::process::Command::new(env::current_exe()?);
        probe.args(["--probe-client", h.name]);
        if h.name == "claude"
            && let Some(path) = launch::claude_path()?
        {
            probe.env("PATH", path);
        }
        let output = history::read_json(
            &mut probe,
            None,
            &AtomicBool::new(false),
            Duration::from_secs(5),
            16384,
        );
        let message = output
            .as_ref()
            .ok()
            .and_then(Value::as_str)
            .unwrap_or("version check failed or timed out");
        println!("{:<14}{}", h.name, message.escape_default());
    }
    ensure!(running.is_some() && ok, "host or harnctl unavailable");
    Ok(())
}
