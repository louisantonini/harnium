use crate::core::Result;
use serde_json::{Value, json};
use std::os::unix::{
    fs::{FileTypeExt, MetadataExt},
    net::UnixStream,
};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tungstenite::{Message, WebSocket};

pub fn probe(socket: &str, pid: Option<u64>) -> Result<()> {
    let mut inspector = connect(socket, pid)?;
    let _ = inspector.ws.close(None);
    Ok(())
}

pub fn connect(socket: &str, pid: Option<u64>) -> Result<Inspector> {
    let path = private_path(socket)?;
    let metadata = path.symlink_metadata()?;
    if !metadata.file_type().is_socket() || metadata.uid() != uid() {
        return Err("expected an owned inspector socket".into());
    }
    let stream = UnixStream::connect(path)?;
    let timeout = Some(Duration::from_secs(2));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    let (ws, _) = tungstenite::client("ws://localhost/", stream)?;
    let mut inspector = Inspector { ws, id: 0 };
    let revision = inspector.call(
        "Runtime.evaluate",
        json!({"expression":"({revision:process.env.HARNCTL_CLAUDE_REVISION,pid:process.pid})","returnByValue":true}),
    )?;
    if revision["result"]["value"]["revision"] != super::super::TARGET {
        return Err("missing or unsupported launch revision".into());
    }
    check_pid(pid, revision["result"]["value"]["pid"].as_u64())?;
    Ok(inspector)
}

fn check_pid(expected: Option<u64>, actual: Option<u64>) -> Result<()> {
    if actual.is_none() || expected.is_some() && expected != actual {
        return Err("inspector process does not match the requested instance".into());
    }
    Ok(())
}

#[test]
fn rejects_cross_instance_access() {
    assert!(check_pid(Some(1), Some(2)).is_err());
    assert!(check_pid(Some(1), None).is_err());
    assert!(check_pid(Some(1), Some(1)).is_ok());
}

fn uid() -> u32 {
    // SAFETY: geteuid has no arguments or preconditions.
    unsafe { libc::geteuid() }
}

fn private_path(raw: &str) -> Result<PathBuf> {
    let path = Path::new(raw);
    let parent = path
        .parent()
        .ok_or("missing socket directory")?
        .canonicalize()?;
    let meta = parent.metadata()?;
    if !meta.is_dir() || meta.uid() != uid() || meta.mode() & 0o077 != 0 {
        return Err("socket directory must be owned by you and private (0700)".into());
    }
    let full = parent.join(path.file_name().ok_or("missing socket filename")?);
    if full.as_os_str().len() > 103
        || !full
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || b"/-._".contains(c))
    {
        return Err("use a short socket path with simple ASCII characters".into());
    }
    Ok(full)
}

pub fn endpoint(raw: &str) -> Result<String> {
    let path = private_path(raw)?;
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        _ => return Err("socket path must be unused".into()),
    }
    let banner = super::super::native(&["--version"])?;
    if banner.split_whitespace().next() != Some(super::super::TARGET) {
        return Err("unsupported Claude Code revision for live inspection".into());
    }
    Ok(format!("ws+unix://{}", path.display()))
}

pub struct Inspector {
    ws: WebSocket<UnixStream>,
    id: u32,
}
impl Inspector {
    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        self.ws.send(Message::text(
            json!({"id":self.id,"method":method,"params":params}).to_string(),
        ))?;
        for _ in 0..64 {
            let message = self.ws.read()?;
            if message.is_close() {
                return Err("inspector disconnected".into());
            }
            if !message.is_text() {
                continue;
            }
            let mut reply: Value = serde_json::from_str(message.to_text()?)?;
            if reply["id"] != self.id {
                continue;
            }
            if reply.get("error").is_some() || reply["result"]["wasThrown"] == true {
                return Err(format!("inspector rejected {method}").into());
            }
            return Ok(reply["result"].take());
        }
        Err("inspector response missing".into())
    }

    fn receiver(&mut self, func: &Value) -> Result<Value> {
        let id = func["result"]["objectId"]
            .as_str()
            .ok_or("missing UI listener")?;
        let props = self.call(
            "Runtime.getProperties",
            json!({"objectId":id,"ownProperties":true}),
        )?;
        let bound = props["internalProperties"]
            .as_array()
            .and_then(|a| a.iter().find(|p| p["name"] == "boundThis"))
            .ok_or("UI receiver unavailable")?;
        Ok(json!(
            bound["value"]["objectId"]
                .as_str()
                .ok_or("missing UI object")?
        ))
    }

    pub fn read(&mut self, selector: &str) -> Result<Value> {
        let expression = "process.stdin.listeners('readable').find(f=>f.name==='handleReadable')";
        let listener = self.call("Runtime.evaluate", json!({"expression":expression}))?;
        let terminal = self.receiver(&listener)?;
        let input = self.call(
            "Runtime.callFunctionOn",
            json!({
                "objectId":terminal, "functionDeclaration":"function(){return this.host.onInput}"
            }),
        )?;
        let renderer = self.receiver(&input)?;
        let mut reply=self.call("Runtime.callFunctionOn",json!({
            "objectId":renderer, "functionDeclaration":include_str!("read.js").replace("SELECTOR",selector), "returnByValue":true
        }))?;
        let value = reply["result"]["value"].take();
        if !value.is_object() {
            return Err("no unique match in the active UI".into());
        }
        Ok(value)
    }
}
