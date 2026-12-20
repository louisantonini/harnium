//! Codex live user config reload binding via `config/batchWrite` on a local App Server daemon
//! socket (`0.179.0`).
//!
//! Sends a typed `ConfigBatchWriteParams` request with `edits: []` and `reloadUserConfig: true`
//! without inventing dummy config writes. Validates `ConfigWriteResponse` (`status`, `version`,
//! `filePath`, `overriddenMetadata`).

use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::DaemonClient;
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};

pub const SELECTOR: &str = "config/batchWrite";

use super::events::{DAEMON_SHAPE, daemon_info_json};

pub const RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("status", Shape::String),
    ("version", Shape::String),
    ("file_path", Shape::String),
    ("overridden_metadata", Shape::Any),
    ("daemon", DAEMON_SHAPE),
]);

pub fn arguments() -> Vec<Arg> {
    vec![option("socket", "PATH").required(true)]
}

pub const CONFIG_RELOAD: Binding = Binding::new(
    "protocol.config.batch_write",
    "Request a user configuration reload for loaded threads without submitting configuration edits",
    "client->server config/batchWrite · app-server-protocol/src/protocol/common.rs#ClientRequest::ConfigBatchWrite · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(SELECTOR),
    },
)
.bind(Contract {
    path: "app-server config reload",
    args: arguments,
    effect: Effect::Edit,
    response: Response::Json(RESPONSE_SHAPE),
});

pub const BINDINGS: &[Binding] = &[CONFIG_RELOAD];

pub fn handles(selector: &str) -> bool {
    selector == SELECTOR
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    if selector != SELECTOR {
        return Err(format!("unsupported config reload selector `{selector}`").into());
    }
    let socket = matches
        .get_one::<String>("socket")
        .map(String::as_str)
        .unwrap_or("");
    if socket.trim().is_empty() {
        return Err("--socket must be a non-empty path".into());
    }
    Ok(())
}

fn validate_response(raw: &Value) -> Result<()> {
    if !matches!(raw["status"].as_str(), Some("ok" | "okOverridden")) {
        return Err("unrecognised config/batchWrite status".into());
    }
    for field in ["version", "filePath"] {
        if raw[field].as_str().is_none_or(str::is_empty) {
            return Err(format!("missing config/batchWrite {field}").into());
        }
    }
    Ok(())
}

pub fn execute(client: &mut DaemonClient, selector: &str, matches: &ArgMatches) -> Result<Output> {
    validate_args(selector, matches)?;
    let raw = client.request_raw(
        SELECTOR,
        Some(json!({"edits": [], "reloadUserConfig": true})),
    )?;
    validate_response(&raw)?;
    Ok(Output::Json(json!({
        "status": raw["status"],
        "version": raw["version"],
        "file_path": raw["filePath"],
        "overridden_metadata": raw["overriddenMetadata"],
        "daemon": daemon_info_json(client),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<ArgMatches> {
        Ok(CONFIG_RELOAD
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server config reload").chain(args.iter().copied()),
            )?)
    }

    #[test]
    fn handles_only_config_batch_write_selector() {
        assert!(handles("config/batchWrite"));
        assert!(!handles("config/read"));
        assert!(!handles("config/value/write"));
    }

    #[test]
    fn validate_args_accepts_socket_and_rejects_bad_selector() {
        let matches = parse(&["--socket", "/tmp/codex.sock"]).unwrap();
        assert!(validate_args(SELECTOR, &matches).is_ok());
        assert!(validate_args("config/read", &matches).is_err());
    }

    #[test]
    fn check_reload_result() {
        let mut raw =
            json!({"status": "ok", "version": "abc", "filePath": "/tmp/codex/config.toml"});
        assert!(validate_response(&raw).is_ok());
        raw["status"] = json!("okOverridden");
        assert!(validate_response(&raw).is_ok());
        raw["status"] = json!("unexpected");
        assert!(validate_response(&raw).is_err());
        assert!(validate_response(&json!({"status":"ok"})).is_err());
    }
}
