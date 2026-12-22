use crate::core::Result;
use serde_json::{Value, json};
use std::os::unix::{
    fs::{FileTypeExt, MetadataExt},
    net::UnixStream,
};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tungstenite::{Message, WebSocket};

pub fn probe_identity(socket: &str) -> Result<(PathBuf, u64)> {
    let (mut inspector, path, actual_pid) = connect_with_identity(socket, None)?;
    let _ = inspector.ws.close(None);
    Ok((path, actual_pid))
}

pub fn probe_instance_socket(socket: &str, pid: u64) -> Result<PathBuf> {
    let (mut inspector, path, _) = connect_with_identity(socket, Some(pid))?;
    let _ = inspector.ws.close(None);
    Ok(path)
}

pub fn connect(socket: &str, pid: Option<u64>) -> Result<Inspector> {
    connect_with_identity(socket, pid).map(|(inspector, _, _)| inspector)
}

fn connect_with_identity(socket: &str, pid: Option<u64>) -> Result<(Inspector, PathBuf, u64)> {
    let path = private_path(socket)?;
    let metadata = path.symlink_metadata()?;
    if !metadata.file_type().is_socket() || metadata.uid() != uid() {
        return Err("expected an owned inspector socket".into());
    }
    let stream = UnixStream::connect(&path)?;
    let timeout = Some(Duration::from_secs(2));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    let (ws, _) = tungstenite::client("ws://localhost/", stream)?;
    let mut inspector = Inspector {
        ws,
        id: std::process::id() % 100_000,
    };
    let revision = inspector.call(
        "Runtime.evaluate",
        json!({"expression":"({revision:process.env.HARNCTL_CLAUDE_REVISION,pid:process.pid})","returnByValue":true}),
    )?;
    let launched = revision["result"]["value"]["revision"]
        .as_str()
        .ok_or("missing or unsupported launch revision")?;
    crate::compatibility::check(
        super::super::REQUIREMENT,
        launched,
        "missing or unsupported launch revision",
    )?;
    let actual_pid = revision["result"]["value"]["pid"].as_u64();
    check_pid(pid, actual_pid)?;
    Ok((inspector, path, actual_pid.unwrap()))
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
    Ok(format!("ws+unix://{}", path.display()))
}

pub struct Inspector {
    ws: WebSocket<UnixStream>,
    id: u32,
}
impl Inspector {
    pub(crate) fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        // Concurrent Bun clients can receive each other's replies. Reserve the low digits for the process.
        self.id = (self.id + 100_000) % 2_000_000_000;
        self.ws.send(Message::text(
            json!({"id":self.id,"method":method,"params":params}).to_string(),
        ))?;
        for _ in 0..1024 {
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

    pub(crate) fn renderer(&mut self) -> Result<Value> {
        let expression = "process.stdin.listeners('readable').find(f=>f.name==='handleReadable')";
        let listener = self.call("Runtime.evaluate", json!({"expression":expression}))?;
        let terminal = self.receiver(&listener)?;
        let input = self.call(
            "Runtime.callFunctionOn",
            json!({
                "objectId":terminal, "functionDeclaration":"function(){return this.host.onInput}"
            }),
        )?;
        self.receiver(&input)
    }

    pub(crate) fn wait_for_event(&mut self, promise: Value, timeout: Duration) -> Result<Value> {
        self.ws.get_mut().set_read_timeout(Some(timeout))?;
        let reply = self.call(
            "Runtime.awaitPromise",
            json!({"promiseObjectId":promise,"returnByValue":true}),
        )?;
        self.call("Runtime.releaseObject", json!({"objectId":promise}))?;
        Ok(reply["result"]["value"].clone())
    }

    pub(crate) fn call_global_async(
        &mut self,
        function_declaration: &str,
        input: Value,
        timeout: Duration,
    ) -> Result<Value> {
        let global = self.call(
            "Runtime.evaluate",
            json!({"expression":"globalThis","returnByValue":false}),
        )?;
        let global_id = global["result"]["objectId"]
            .as_str()
            .ok_or("missing inspector global object")?
            .to_owned();
        let outcome = (|| -> Result<Value> {
            let reply = self.call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": global_id,
                    "functionDeclaration": function_declaration,
                    "arguments": [{"value": input}],
                    "returnByValue": false,
                }),
            )?;
            let promise_id = reply["result"]["objectId"]
                .as_str()
                .ok_or("missing inspector async promise")?;
            self.wait_for_event(json!(promise_id), timeout)
        })();
        let _ = self.call("Runtime.releaseObject", json!({"objectId": global_id}));
        outcome
    }

    pub(crate) fn call_renderer(
        &mut self,
        function_declaration: &str,
        input: Option<Value>,
    ) -> Result<Value> {
        let renderer = self.renderer()?;
        let mut params = json!({
            "objectId": renderer,
            "functionDeclaration": function_declaration,
            "returnByValue": true
        });
        if let Some(input) = input {
            params["arguments"] = json!([{"value": input}]);
        }
        let reply = self.call("Runtime.callFunctionOn", params)?;
        Ok(reply["result"]["value"].clone())
    }

    pub fn read(&mut self, selector: &str) -> Result<Value> {
        let value = self.call_renderer(
            &include_str!("read.js").replace("SELECTOR", selector),
            None,
        )?;
        if !value.is_object() {
            return Err("no unique match in the active UI".into());
        }
        Ok(value)
    }
}
