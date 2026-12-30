//! Native interactive controls and read-only reports. Reported values can
//! include modes that cannot be requested on launch.
use super::{Harness, LaunchSpecification};
use crate::core::Result;
use serde_json::Value;
use std::path::Path;

macro_rules! choices {
    ($name:ident { $($variant:ident => $text:literal),+ }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub const VALUES: [&'static str; [$($text),+].len()] = [$($text),+];
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
        }
        impl std::str::FromStr for $name {
            type Err = &'static str;
            fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
                match value {
                    $($text => Ok(Self::$variant),)+
                    _ => Err(concat!("Unsupported ", stringify!($name))),
                }
            }
        }
    };
}

choices!(CodexSandbox { ReadOnly => "read-only", WorkspaceWrite => "workspace-write", Full => "danger-full-access" });
choices!(CodexApproval { OnRequest => "on-request", Never => "never" });
choices!(ClaudeMode { Default => "default", Manual => "manual", AcceptEdits => "acceptEdits", Plan => "plan", Auto => "auto", DontAsk => "dontAsk" });
choices!(AgyMode { Auto => "auto", Plan => "plan", AcceptEdits => "accept-edits" });

/// Omitted controls inherit native settings. Each variant targets one harness.
#[derive(Clone, Copy, Debug)]
pub enum LaunchControls {
    Codex {
        sandbox: Option<CodexSandbox>,
        approval: Option<CodexApproval>,
        workspace_write_network: Option<bool>,
        disable_update_check: bool,
    },
    Claude {
        mode: Option<ClaudeMode>,
        disable_auto_update: bool,
    },
    Antigravity {
        mode: Option<AgyMode>,
        sandbox: bool,
    },
}

impl Harness {
    /// Combine typed controls with other harnctl launch options. The controls
    /// own the native passthrough boundary so overrides cannot be appended twice.
    pub fn launch_with_controls(
        &self,
        harnctl: &Path,
        directory: &Path,
        options: &[String],
        controls: LaunchControls,
    ) -> Result<LaunchSpecification> {
        if options.iter().any(|arg| arg == "--") {
            return Err("typed launch controls require options before native passthrough".into());
        }
        let mut args = options.to_vec();
        match (self.name, controls) {
            (
                "codex",
                LaunchControls::Codex {
                    sandbox,
                    approval,
                    workspace_write_network,
                    disable_update_check,
                },
            ) => {
                if workspace_write_network.is_some()
                    && sandbox != Some(CodexSandbox::WorkspaceWrite)
                {
                    return Err("network access requires workspace-write".into());
                }
                if let Some(value) = sandbox {
                    args.extend(["--sandbox".into(), value.as_str().into()]);
                }
                if let Some(value) = approval {
                    args.extend(["--approval-policy".into(), value.as_str().into()]);
                }
                if disable_update_check || workspace_write_network.is_some() {
                    args.push("--".into());
                }
                if disable_update_check {
                    args.extend(["-c".into(), "check_for_update_on_startup=false".into()]);
                }
                if let Some(enabled) = workspace_write_network {
                    args.extend([
                        "-c".into(),
                        format!("sandbox_workspace_write.network_access={enabled}"),
                    ]);
                }
            }
            (
                "claude",
                LaunchControls::Claude {
                    mode,
                    disable_auto_update,
                },
            ) => {
                if disable_auto_update {
                    args.push("--no-auto-update".into());
                }
                if let Some(value) = mode {
                    args.extend(["--permission-mode".into(), value.as_str().into()]);
                }
            }
            ("antigravity", LaunchControls::Antigravity { mode, sandbox }) => {
                if let Some(value) = mode {
                    args.extend(["--mode".into(), value.as_str().into()]);
                }
                if sandbox {
                    args.push("--sandbox".into());
                }
            }
            _ => return Err("launch controls belong to another harness".into()),
        }
        self.launch_specification(harnctl, directory, &args)
    }
}

/// A present report replaces all fields from the previous report. Unknown
/// native names remain available to callers without becoming launch controls.
#[derive(Debug, PartialEq, Eq)]
pub enum CallbackPermissions<'a> {
    Claude {
        mode: Option<&'a str>,
    },
    Antigravity {
        mode: Option<&'a str>,
        sandbox: Option<bool>,
    },
}

impl<'a> CallbackPermissions<'a> {
    pub fn decode(kind: &str, data: &'a Value) -> Option<Self> {
        match kind {
            "claude" if data.get("permission_mode").is_some() => Some(Self::Claude {
                mode: data["permission_mode"].as_str(),
            }),
            "antigravity" if data.get("cycle_mode").is_some() || data.get("sandbox").is_some() => {
                Some(Self::Antigravity {
                    mode: data["cycle_mode"].as_str(),
                    sandbox: data["sandbox"]["enabled"].as_bool(),
                })
            }
            _ => None,
        }
    }

    pub fn known_mode(&self) -> Option<&'a str> {
        match *self {
            Self::Claude { mode } => {
                mode.filter(|m| *m == "bypassPermissions" || ClaudeMode::VALUES.contains(m))
            }
            Self::Antigravity { mode, .. } => mode.filter(|m| AgyMode::VALUES.contains(m)),
        }
    }
}

/// Bounded metadata from one Codex turn_context record.
#[derive(Debug, PartialEq, Eq)]
pub struct CodexTurnPolicy {
    pub timestamp: Option<String>,
    pub sandbox: Option<String>,
    pub network_access: Option<bool>,
    pub approval: Option<String>,
}

impl CodexTurnPolicy {
    pub fn decode(record: &Value) -> Option<Self> {
        if record["type"] != "turn_context" {
            return None;
        }
        let p = &record["payload"];
        let field = |v: &Value| v.as_str().filter(|s| s.len() <= 64).map(str::to_owned);
        Some(Self {
            timestamp: field(&record["timestamp"]),
            approval: field(&p["approval_policy"]),
            sandbox: field(&p["sandbox_policy"]["type"]),
            network_access: p["sandbox_policy"]["network_access"].as_bool(),
        })
    }

    pub fn known_sandbox(&self) -> Option<&str> {
        self.sandbox
            .as_deref()
            .filter(|s| *s == "external-sandbox" || CodexSandbox::VALUES.contains(s))
    }

    pub fn known_approval(&self) -> Option<&str> {
        self.approval.as_deref().filter(|s| {
            matches!(*s, "untrusted" | "on-failure") || CodexApproval::VALUES.contains(s)
        })
    }
}
