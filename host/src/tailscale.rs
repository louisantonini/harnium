use crate::*;
use std::net::IpAddr;
use std::process::Command;

fn cli() -> PathBuf {
    if let Some(path) = env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("tailscale"))
            .find(|path| path.is_file())
    }) {
        return path;
    }
    #[cfg(target_os = "macos")]
    {
        let app = Path::new("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
        if app.is_file() {
            return app.to_owned();
        }
    }
    "tailscale".into()
}

fn address(peer: &Value) -> Option<String> {
    peer["TailscaleIPs"]
        .as_array()?
        .iter()
        .filter_map(|v| v.as_str()?.parse::<IpAddr>().ok())
        .find(|ip| match ip {
            IpAddr::V4(v) => v.octets()[0] == 100 && (64..128).contains(&v.octets()[1]),
            IpAddr::V6(v) => v.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
        })
        .map(|ip| ip.to_string())
}

fn peers(status: &Value) -> Result<Value> {
    ensure!(
        status["BackendState"] == "Running",
        "Tailscale is not connected on this host."
    );
    let mut hosts = BTreeMap::new();
    if let Some(peers) = status["Peer"].as_object() {
        for peer in peers.values() {
            if peer["Online"] != true {
                continue;
            }
            let Some(ip) = address(peer) else { continue };
            let name: String = text(peer, "HostName")
                .chars()
                .filter(|c| !c.is_control())
                .take(80)
                .collect();
            let name = if name.is_empty() { ip.clone() } else { name };
            hosts.insert(
                (name.clone(), ip.clone()),
                json!({"name":name, "address":ip}),
            );
        }
    }
    Ok(json!({"peers":hosts.into_values().take(512).collect::<Vec<_>>()}))
}

pub fn status(cancel: &AtomicBool) -> Result<Value> {
    history::read_json(
        Command::new(cli()).args(["status", "--json"]),
        None,
        cancel,
        Duration::from_secs(5),
        8 * 1024 * 1024,
    )
    .map_err(|_| {
        anyhow!("Could not read Tailscale status. Check the Tailscale CLI on the connected host.")
    })
}

pub fn discover(cancel: &AtomicBool) -> Value {
    let result = status(cancel).and_then(|status| peers(&status));
    result.unwrap_or_else(|e| json!({"peers":[],"error":e.to_string()}))
}

#[test]
fn discovery_only_returns_online_peer_names_and_tailnet_addresses() {
    let data = json!({"BackendState":"Running","Self":{"HostName":"self"},"Peer":{
        "a":{"HostName":"work","TailscaleIPs":["100.70.1.1"],"Online":true,"UserID":123},
        "b":{"HostName":"offline","TailscaleIPs":["100.70.1.2"],"Online":false},
        "c":{"HostName":"wrong","TailscaleIPs":["127.0.0.1"],"Online":true},
        "d":{"HostName":"alpha","TailscaleIPs":["fd7a:115c:a1e0::3"],"Online":true}
    }});
    assert_eq!(
        peers(&data).unwrap(),
        json!({"peers":[{"name":"alpha","address":"fd7a:115c:a1e0::3"},{"name":"work","address":"100.70.1.1"}]})
    );
    assert!(peers(&json!({"BackendState":"Stopped"})).is_err());
}
