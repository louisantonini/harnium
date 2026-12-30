pub mod account;
pub mod background_terminals;
pub mod collaboration_modes;
pub mod compact;
pub mod config_reload;
pub mod context;
pub mod daemon;
pub mod decisions;
pub mod events;
pub mod exec;
pub mod history;
pub mod hooks;
pub mod instances;
pub mod launch;
pub mod mcp;
pub mod models;
mod pending;
pub mod permissions;
pub mod rate_limits;
pub mod rollout;
pub mod session_fork;
pub mod session_read;
pub mod session_start;
pub mod skill_settings;
pub mod skills;
pub mod status;
pub mod subagents;
pub mod switch_model;
pub mod temp_hooks;
pub mod thread_writer;
pub mod token_usage;
pub mod turn;
pub mod turn_start;
pub mod user_input;

pub(super) fn validate_model(value: &str) -> crate::core::Result<()> {
    if value.is_empty()
        || value.starts_with('-')
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("invalid --model".into());
    }
    Ok(())
}

pub(super) fn model_args(value: &str) -> [&str; 2] {
    ["--model", value]
}

pub(super) fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

pub(super) fn is_lowercase_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(idx, &b)| {
            if matches!(idx, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_digit() || matches!(b, b'a'..=b'f')
            }
        })
}

fn parse_project(args: &crate::core::Inputs) -> crate::core::Result<std::path::PathBuf> {
    parse_optional_project(args)?.ok_or_else(|| "missing --project directory".into())
}

fn parse_optional_project(
    args: &crate::core::Inputs,
) -> crate::core::Result<Option<std::path::PathBuf>> {
    let Some(raw) = args.text("project") else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err("expected non-empty --project directory".into());
    }
    resolve_project(raw).map(Some)
}

pub(super) fn parse_project_dir(raw: &str) -> crate::core::Result<std::path::PathBuf> {
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err("expected valid --project directory".into());
    }
    canonical_project(raw, || {
        format!("--project directory `{raw}` does not exist or cannot be resolved")
    })
}

fn resolve_project(path: impl AsRef<std::path::Path>) -> crate::core::Result<std::path::PathBuf> {
    canonical_project(path, || "project directory does not exist or cannot be resolved".into())
}

fn canonical_project(
    path: impl AsRef<std::path::Path>,
    error: impl FnOnce() -> String,
) -> crate::core::Result<std::path::PathBuf> {
    let canonical = path.as_ref().canonicalize().map_err(|_| error())?;
    if !canonical.is_dir() {
        return Err("expected --project to be a directory".into());
    }
    if canonical.to_str().is_none() {
        return Err("expected UTF-8 --project path".into());
    }
    Ok(canonical)
}

fn parse_opaque_token(raw: &str, flag_name: &str) -> crate::core::Result<String> {
    if raw.is_empty() || raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err(format!("expected non-empty {flag_name} without control characters").into());
    }
    Ok(raw.to_owned())
}

pub(super) fn same_project(expected_canonical: &std::path::Path, recorded_cwd: &str) -> bool {
    if recorded_cwd.is_empty() {
        return false;
    }
    let recorded = std::path::Path::new(recorded_cwd);
    if !recorded.is_absolute() {
        return false;
    }
    let resolved = recorded
        .canonicalize()
        .unwrap_or_else(|_| recorded.to_path_buf());
    resolved == expected_canonical
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SensitiveCategory {
    InternalPrompt,
    HiddenReasoning,
    InternalSnapshot,
    Credentials,
}

pub(super) fn classify_sensitive_key(key: &str) -> Option<SensitiveCategory> {
    let normalized: String = key
        .chars()
        .filter(|&c| c != '_' && c != '-')
        .flat_map(char::to_lowercase)
        .collect();
    match normalized.as_str() {
        "baseinstructions"
        | "developerinstructions"
        | "userinstructions"
        | "systemprompt"
        | "developerprompt" => Some(SensitiveCategory::InternalPrompt),
        "rawcontent"
        | "encryptedcontent"
        | "hiddenreasoning"
        | "rawreasoning"
        | "thinking"
        | "thoughtsignature" => Some(SensitiveCategory::HiddenReasoning),
        "envsnapshot"
        | "environmentvariables"
        | "configsnapshot"
        | "rawrequest"
        | "debugdump" => Some(SensitiveCategory::InternalSnapshot),
        "authorization"
        | "apikey"
        | "xapikey"
        | "accesstoken"
        | "refreshtoken"
        | "idtoken"
        | "authtoken"
        | "bearertoken"
        | "oauthtoken"
        | "sessiontoken"
        | "clientsecret"
        | "credentials"
        | "secret"
        | "secretkey"
        | "password"
        | "privatekey"
        | "cookie"
        | "setcookie"
        | "authheader"
        | "authheaders" => Some(SensitiveCategory::Credentials),
        _ => None,
    }
}

pub(super) fn redact_url_userinfo(raw: &str) -> Option<String> {
    let scheme_idx = raw.find("://")?;
    let after_scheme = scheme_idx + 3;
    let rest = &raw[after_scheme..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let at_idx = authority.rfind('@')?;
    if at_idx == 0 {
        return None;
    }
    Some(format!(
        "{}<redacted>@{}",
        &raw[..after_scheme],
        &rest[at_idx + 1..]
    ))
}

pub(super) fn socket_arg() -> clap::Arg {
    crate::core::contract::option("socket", "PATH")
        .required(true)
        .help("Local App Server daemon Unix socket path (find via `harnctl codex process instance list`)")
}

pub(super) fn thread_arg() -> clap::Arg {
    crate::core::contract::option("thread", "THREAD_ID")
        .required(true)
        .help("Target thread ID (find loaded IDs via `harnctl codex app-server session loaded`)")
}

pub(super) fn project_arg() -> clap::Arg {
    crate::core::contract::option("project", "DIR")
        .required(true)
        .help("Project directory used to scope queries and verify thread ownership")
}

pub(super) fn attach_arg() -> clap::Arg {
    crate::core::contract::flag("attach")
        .help("Required opt-in to subscribe to the live thread via thread/resume to inspect or answer pending requests")
}

pub(super) fn cursor_arg() -> clap::Arg {
    crate::core::contract::option("cursor", "CURSOR")
        .help("Opaque pagination cursor from a previous response")
}

pub(super) fn limit_arg(value_name: &'static str) -> clap::Arg {
    crate::core::contract::option("limit", value_name)
        .help("Maximum number of entries to return per page (positive integer)")
}

fn frame_limit_arg() -> clap::Arg {
    crate::core::contract::option("max-frame-bytes", "BYTES")
        .help("Maximum bytes per App Server response line (default 4 MiB)")
}

fn with_frame_limit(
    args: &crate::core::Inputs,
    mut config: super::interfaces::app_server::Config,
) -> crate::core::Result<super::interfaces::app_server::Config> {
    if let Some(raw) = args.text("max-frame-bytes") {
        config.max_line_bytes = raw
            .parse::<std::num::NonZeroUsize>()
            .map_err(|_| "expected positive --max-frame-bytes")?
            .get();
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::super::INTERFACES;

    #[test]
    fn every_codex_input_has_non_empty_description() {
        for interface in INTERFACES {
            for binding in interface.bindings() {
                let Some(spec) = binding.contract else {
                    continue;
                };
                let desc = spec.describe_for(interface);
                let inputs = desc["inputs"].as_array().unwrap();
                for input in inputs {
                    let name = input["name"].as_str().unwrap();
                    let text = input["description"].as_str().unwrap_or("");
                    assert!(
                        !text.trim().is_empty(),
                        "{} ({}) input `{name}` is missing a description",
                        binding.name,
                        spec.path
                    );
                }
            }
        }
    }
}
