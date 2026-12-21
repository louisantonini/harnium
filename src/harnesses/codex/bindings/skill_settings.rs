//! Codex skills configuration bindings (`skills/config/write` and `skills/extraRoots/set`)
//! over an existing local App Server daemon socket (`0.179.0`).
//!
//! Never starts a daemon implicitly; callers must pass an explicit `--socket`.

use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use crate::harnesses::codex::interfaces::daemon::DaemonClient;
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Value, json};
use std::path::Path;

pub const SELECTOR_CONFIG_WRITE: &str = "skills/config/write";
pub const SELECTOR_EXTRA_ROOTS_SET: &str = "skills/extraRoots/set";

use super::events::{DAEMON_SHAPE, daemon_info_json};

pub const CONFIG_WRITE_RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("effective_enabled", Shape::Boolean),
    ("daemon", DAEMON_SHAPE),
]);

pub const EXTRA_ROOTS_SET_RESPONSE_SHAPE: Shape = Shape::Object(&[
    ("extra_roots", Shape::Array(&Shape::String)),
    ("cleared", Shape::Boolean),
    ("daemon", DAEMON_SHAPE),
]);

fn config_write_args() -> Vec<Arg> {
    vec![
        super::socket_arg(),
        option("path", "PATH")
            .required_unless_arg("name")
            .conflicts_with("name")
            .help("Absolute path to the skill file to enable or disable (required unless --name; conflicts with --name)"),
        option("name", "NAME")
            .required_unless_arg("path")
            .conflicts_with("path")
            .help("Skill name to enable or disable (required unless --path; conflicts with --path)"),
        flag("enable")
            .required_unless_arg("disable")
            .conflicts_with("disable")
            .help("Enable the selected skill in the daemon (required unless --disable; conflicts with --disable)"),
        flag("disable")
            .required_unless_arg("enable")
            .conflicts_with("enable")
            .help("Disable the selected skill in the daemon (required unless --enable; conflicts with --enable)"),
    ]
}

fn extra_roots_set_args() -> Vec<Arg> {
    vec![
        super::socket_arg(),
        option("root", "DIR")
            .action(ArgAction::Append)
            .required_unless_arg("clear")
            .conflicts_with("clear")
            .help("Absolute directory path to add as a daemon-wide skill root (repeatable; required unless --clear; conflicts with --clear)"),
        flag("clear")
            .required_unless_arg("root")
            .conflicts_with("root")
            .help("Clear daemon-wide extra skill roots (required unless --root; conflicts with --root)"),
    ]
}

pub const SKILLS_CONFIG_WRITE: Binding = Binding::new(
    "protocol.skills.config.write",
    "Enable or disable a skill by explicit path or name via an existing local daemon socket",
    "app-server client->server skills/config/write · app-server-protocol/src/protocol/common.rs#ClientRequest::SkillsConfigWrite · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(SELECTOR_CONFIG_WRITE),
    },
)
.bind(Contract {
    path: "app-server skills config write",
    args: config_write_args,
    effect: Effect::Edit,
    response: Response::Json(CONFIG_WRITE_RESPONSE_SHAPE),
});

pub const SKILLS_EXTRA_ROOTS_SET: Binding = Binding::new(
    "protocol.skills.extra_roots.set",
    "Set or clear daemon-wide skill roots. Other clients see these roots after the setter disconnects. They expire on daemon restart.",
    "app-server client->server skills/extraRoots/set · app-server-protocol/src/protocol/common.rs#ClientRequest::SkillsExtraRootsSet · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        mechanism: crate::core::Mechanism::UnixSocket,
        custom: false,
        target: Target::Socket(SELECTOR_EXTRA_ROOTS_SET),
    },
)
.bind(Contract {
    path: "app-server skills extra-roots set",
    args: extra_roots_set_args,
    effect: Effect::Edit,
    response: Response::Json(EXTRA_ROOTS_SET_RESPONSE_SHAPE),
});

pub const BINDINGS: &[Binding] = &[SKILLS_CONFIG_WRITE, SKILLS_EXTRA_ROOTS_SET];

pub fn handles(selector: &str) -> bool {
    matches!(selector, SELECTOR_CONFIG_WRITE | SELECTOR_EXTRA_ROOTS_SET)
}

pub fn validate_args(selector: &str, matches: &ArgMatches) -> Result<()> {
    validate_non_empty_socket(matches)?;
    match selector {
        SELECTOR_CONFIG_WRITE => {
            let _ = parse_config_write_params(matches)?;
            Ok(())
        }
        SELECTOR_EXTRA_ROOTS_SET => {
            let _ = parse_extra_roots_params(matches)?;
            Ok(())
        }
        _ => Err(format!("unsupported skills settings selector `{selector}`").into()),
    }
}

pub fn execute(client: &mut DaemonClient, selector: &str, matches: &ArgMatches) -> Result<Output> {
    match selector {
        SELECTOR_CONFIG_WRITE => {
            let params = parse_config_write_params(matches)?;
            let raw = client.request_raw(SELECTOR_CONFIG_WRITE, Some(params))?;
            let effective_enabled = validate_config_write_response(raw)?;
            Ok(Output::Json(json!({
                "effective_enabled": effective_enabled,
                "daemon": daemon_info_json(client),
            })))
        }
        SELECTOR_EXTRA_ROOTS_SET => {
            let (roots, cleared) = parse_extra_roots_params(matches)?;
            let params = json!({ "extraRoots": roots });
            let raw = client.request_raw(SELECTOR_EXTRA_ROOTS_SET, Some(params))?;
            validate_extra_roots_response(raw)?;
            Ok(Output::Json(json!({
                "extra_roots": roots,
                "cleared": cleared,
                "daemon": daemon_info_json(client),
            })))
        }
        _ => Err(format!("unsupported skills settings selector `{selector}`").into()),
    }
}

fn validate_non_empty_socket(matches: &ArgMatches) -> Result<()> {
    let raw = matches
        .get_one::<String>("socket")
        .ok_or("missing --socket path")?;
    if raw.trim().is_empty() {
        return Err("expected non-empty --socket path".into());
    }
    Ok(())
}

fn parse_config_write_params(matches: &ArgMatches) -> Result<Value> {
    let enabled = matches.get_flag("enable");
    if let Some(path) = matches.get_one::<String>("path") {
        if !Path::new(path).is_absolute() {
            return Err("expected absolute --path".into());
        }
        Ok(json!({"path": path, "enabled": enabled}))
    } else {
        let name = matches
            .get_one::<String>("name")
            .filter(|s| !s.trim().is_empty())
            .ok_or("expected non-empty --name")?;
        Ok(json!({"name": name, "enabled": enabled}))
    }
}

fn parse_extra_roots_params(matches: &ArgMatches) -> Result<(Vec<&str>, bool)> {
    let roots: Vec<_> = matches
        .get_many::<String>("root")
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
    if roots.iter().any(|root| !Path::new(root).is_absolute()) {
        return Err("expected absolute --root directories".into());
    }
    if roots.is_empty() && !matches.get_flag("clear") {
        return Err("expected --root DIR or --clear".into());
    }
    Ok((roots, matches.get_flag("clear")))
}

fn validate_config_write_response(raw: Value) -> Result<bool> {
    let obj = raw
        .as_object()
        .ok_or("skills/config/write response must be a JSON object")?;
    let effective = obj
        .get("effectiveEnabled")
        .and_then(Value::as_bool)
        .ok_or("skills/config/write response missing boolean `effectiveEnabled`")?;
    Ok(effective)
}

fn validate_extra_roots_response(raw: Value) -> Result<()> {
    let obj = raw
        .as_object()
        .ok_or("skills/extraRoots/set response must be a JSON object")?;
    if !obj.is_empty() {
        return Err(format!(
            "skills/extraRoots/set response must be an empty object, got keys: {}",
            obj.keys().cloned().collect::<Vec<_>>().join(", ")
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_config_write(args: &[&str]) -> Result<ArgMatches> {
        Ok(SKILLS_CONFIG_WRITE
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server skills config write").chain(args.iter().copied()),
            )?)
    }

    fn parse_extra_roots(args: &[&str]) -> Result<ArgMatches> {
        Ok(SKILLS_EXTRA_ROOTS_SET
            .contract
            .unwrap()
            .parser()
            .try_get_matches_from(
                std::iter::once("app-server skills extra-roots set").chain(args.iter().copied()),
            )?)
    }

    #[test]
    fn config_write_contract_validation() {
        assert!(parse_config_write(&[]).is_err());
        assert!(parse_config_write(&["--socket", "/tmp/d.sock"]).is_err());
        assert!(parse_config_write(&["--socket", "/tmp/d.sock", "--enable"]).is_err());
        assert!(
            parse_config_write(&[
                "--socket",
                "/tmp/d.sock",
                "--path",
                "/tmp/skill/SKILL.md",
                "--name",
                "my-skill",
                "--enable",
            ])
            .is_err()
        );
        assert!(
            parse_config_write(&[
                "--socket",
                "/tmp/d.sock",
                "--name",
                "my-skill",
                "--enable",
                "--disable",
            ])
            .is_err()
        );

        let ok_name =
            parse_config_write(&["--socket", "/tmp/d.sock", "--name", "my-skill", "--disable"])
                .unwrap();
        assert!(validate_args(SELECTOR_CONFIG_WRITE, &ok_name).is_ok());
        assert_eq!(
            parse_config_write_params(&ok_name).unwrap(),
            json!({ "name": "my-skill", "enabled": false })
        );

        let ok_path = parse_config_write(&[
            "--socket",
            "/tmp/d.sock",
            "--path",
            "/tmp/skills/a/SKILL.md",
            "--enable",
        ])
        .unwrap();
        assert!(validate_args(SELECTOR_CONFIG_WRITE, &ok_path).is_ok());
        assert_eq!(
            parse_config_write_params(&ok_path).unwrap(),
            json!({ "path": "/tmp/skills/a/SKILL.md", "enabled": true })
        );

        let rel_path = parse_config_write(&[
            "--socket",
            "/tmp/d.sock",
            "--path",
            "relative/SKILL.md",
            "--enable",
        ])
        .unwrap();
        assert!(validate_args(SELECTOR_CONFIG_WRITE, &rel_path).is_err());
    }

    #[test]
    fn extra_roots_contract_validation() {
        assert!(parse_extra_roots(&[]).is_err());
        assert!(parse_extra_roots(&["--socket", "/tmp/d.sock"]).is_err());
        assert!(
            parse_extra_roots(&["--socket", "/tmp/d.sock", "--root", "/tmp/r1", "--clear",])
                .is_err()
        );

        let ok_roots = parse_extra_roots(&[
            "--socket",
            "/tmp/d.sock",
            "--root",
            "/tmp/r1",
            "--root",
            "/tmp/r2",
        ])
        .unwrap();
        assert!(validate_args(SELECTOR_EXTRA_ROOTS_SET, &ok_roots).is_ok());
        let (roots, cleared) = parse_extra_roots_params(&ok_roots).unwrap();
        assert_eq!(roots, vec!["/tmp/r1", "/tmp/r2"]);
        assert!(!cleared);

        let ok_clear = parse_extra_roots(&["--socket", "/tmp/d.sock", "--clear"]).unwrap();
        assert!(validate_args(SELECTOR_EXTRA_ROOTS_SET, &ok_clear).is_ok());
        let (roots, cleared) = parse_extra_roots_params(&ok_clear).unwrap();
        assert!(roots.is_empty());
        assert!(cleared);

        let rel_root =
            parse_extra_roots(&["--socket", "/tmp/d.sock", "--root", "relative/dir"]).unwrap();
        assert!(validate_args(SELECTOR_EXTRA_ROOTS_SET, &rel_root).is_err());
    }
}
