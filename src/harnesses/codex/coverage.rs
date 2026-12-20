use super::{Access, GROUPS, NAME, TARGET};
use crate::core::contract::*;
use crate::core::inventory;
use crate::core::{Binding, Implementation, Output, Target};
use serde_json::{Value, json};

pub const CAPABILITIES: Binding = Binding::new(
    "capabilities",
    "Report version, implemented bindings and session availability as JSON",
    "codex --version and adapter registry",
    &Implementation::native(Target::Global(|_args| {
        let installed = super::installed()?;
        Ok(Output::Json(report(&installed)))
    })),
)
.bind(Contract::read("capabilities", Vec::new, Shape::Object(&[])));

pub(crate) fn report(installed: &str) -> Value {
    let mut result = inventory::report(NAME, installed, TARGET, GROUPS, |_, route| {
        let (eligible, reason) = Access {
            installed: Some(installed),
            socket: None,
        }
        .eligible(route);
        let target = match route.target {
            Target::Global(_) => "global",
            Target::Library(_) if route.id == "local-process" => "process",
            Target::Library(_) => "app_server_stdio",
            Target::Session { .. } => "listed_instance",
            Target::Socket(_) => "app_server",
        };
        inventory::Access {
            kind: target,
            available: eligible,
            reason,
        }
    });
    let Value::Object(details) = json!({
        "limits": [
            "Discovery can list same-user processes. Live thread control requires a compatible App Server socket and a loaded thread.",
            "Launch hooks apply to the child process.",
            "Sources describe the reference revision (rust-v0.179.0)."
        ]
    }) else {
        unreachable!()
    };
    result.as_object_mut().unwrap().extend(details);
    result
}

#[cfg(test)]
mod tests {
    use super::super::{parse_version, require_target_version};
    use super::*;

    fn assert_no_evidence_fields(r: &Value) {
        let obj = r.as_object().unwrap();
        for key in [
            "tested_version",
            "hook_checks",
            "checked_hooks",
            "counts_provisional",
            "verification_by_access",
            "coverage",
            "tested_platform",
        ] {
            assert!(!obj.contains_key(key), "unexpected legacy key {key}");
        }
        let counts = r["counts"].as_object().unwrap();
        assert_eq!(counts.len(), 2, "unexpected counts keys: {counts:?}");
        assert!(counts.contains_key("commands") && counts.contains_key("implemented"));
        for (op_name, entry) in r["reference"].as_object().unwrap() {
            assert_eq!(entry["implemented"], true, "{op_name}");
            let entry_obj = entry.as_object().unwrap();
            assert!(!entry_obj.contains_key("verified"), "{op_name}");
            let imp = entry["implementation"].as_object().unwrap();
            for key in ["verified", "tested_version", "test", "scope"] {
                assert!(!imp.contains_key(key), "{op_name}.{key}");
            }
        }
    }

    #[test]
    fn mismatched_version_gates_library_and_socket_availability() {
        let r = report("0.178.0");
        assert_eq!(r["version_match"], false);
        assert_eq!(r["counts"], json!({"commands": 41, "implemented": 48}));
        assert_no_evidence_fields(&r);
        for op_name in [
            "capabilities",
            "launch.interactive",
            "launch.control.model",
            "launch.control.effort",
            "launch.control.resume",
            "launch.control.fork",
            "launch.control.sandbox",
            "launch.control.approval_policy",
            "launch.exec",
            "launch.exec.instructions",
        ] {
            assert_eq!(r["reference"][op_name]["implemented"], true, "{op_name}");
            assert_eq!(r["reference"][op_name]["available"], true, "{op_name}");
        }
        for op_name in [
            "instance.process.list",
            "session.thread.list",
            "session.thread.read",
            "session.thread.turns.list",
            "session.thread.items.list",
            "session.thread.items.read",
            "session.thread.loaded.list",
            "session.thread.compact.start",
            "session.thread.background_terminals.list",
            "session.thread.model.set",
            "protocol.turn.steer",
            "protocol.turn.interrupt",
            "protocol.turn.status",
            "protocol.turn.start",
            "protocol.turn.events",
            "protocol.turn.events.stream",
            "session.event.thread.token_usage.updated",
            "protocol.tool.request_user_input.pending",
            "protocol.tool.request_user_input",
            "protocol.approval.pending",
            "protocol.approval.command",
            "protocol.approval.file_change",
            "protocol.approval.permissions",
            "subagents.protocol.list",
            "subagents.protocol.observe-activity",
            "protocol.account.read",
            "protocol.model.list",
            "protocol.collaboration_mode.list",
            "protocol.skills.list",
            "protocol.account.rate_limits.read",
            "protocol.mcp_server.status.list",
            "hooks.session_start.inject_context",
            "hooks.user_prompt_submit.inject_context",
            "hooks.pre_tool_use.veto",
            "hooks.session_end.observe",
            "hooks.pre_compact.veto",
            "hooks.subagent_start.observe",
            "hooks.subagent_stop.observe",
        ] {
            assert_eq!(r["reference"][op_name]["implemented"], true, "{op_name}");
            assert_eq!(r["reference"][op_name]["available"], false, "{op_name}");
        }
    }

    #[test]
    fn target_version_reports_implemented_commands_and_availability() {
        let r = report(TARGET);
        assert_eq!(r["version_match"], true);
        assert_eq!(r["harness"], "codex");
        assert_eq!(r["counts"], json!({"commands": 41, "implemented": 48}));
        assert_no_evidence_fields(&r);
        assert_eq!(r["commands"]["capabilities"], "capabilities");
        assert_eq!(r["commands"]["cli launch"], "launch.interactive");
        assert_eq!(r["commands"]["cli exec"], "launch.exec");
        assert_eq!(
            r["commands"]["process instance list"],
            "instance.process.list"
        );
        assert_eq!(
            r["commands"]["app-server session model"],
            "session.thread.model.set"
        );
        assert_eq!(
            r["commands"]["app-server session list"],
            "session.thread.list"
        );
        assert_eq!(
            r["commands"]["app-server session read"],
            "session.thread.read"
        );
        assert_eq!(
            r["commands"]["app-server session turns"],
            "session.thread.turns.list"
        );
        assert_eq!(
            r["commands"]["app-server session items"],
            "session.thread.items.list"
        );
        assert_eq!(
            r["commands"]["app-server session items read"],
            "session.thread.items.read"
        );
        assert_eq!(
            r["commands"]["app-server session loaded"],
            "session.thread.loaded.list"
        );
        assert_eq!(
            r["commands"]["app-server session token-usage"],
            "session.event.thread.token_usage.updated"
        );
        assert_eq!(
            r["commands"]["app-server session compact"],
            "session.thread.compact.start"
        );
        assert_eq!(
            r["commands"]["app-server session background-terminals list"],
            "session.thread.background_terminals.list"
        );
        assert_eq!(
            r["commands"]["app-server turn steer"],
            "protocol.turn.steer"
        );
        assert_eq!(
            r["commands"]["app-server turn interrupt"],
            "protocol.turn.interrupt"
        );
        assert_eq!(
            r["commands"]["app-server turn status"],
            "protocol.turn.status"
        );
        assert_eq!(
            r["commands"]["app-server turn start"],
            "protocol.turn.start"
        );
        assert_eq!(
            r["commands"]["app-server turn events"],
            "protocol.turn.events"
        );
        assert_eq!(
            r["commands"]["app-server turn events stream"],
            "protocol.turn.events.stream"
        );
        assert_eq!(
            r["commands"]["app-server user-input pending"],
            "protocol.tool.request_user_input.pending"
        );
        assert_eq!(
            r["commands"]["app-server user-input reply"],
            "protocol.tool.request_user_input"
        );
        assert_eq!(
            r["commands"]["app-server approval pending"],
            "protocol.approval.pending"
        );
        assert_eq!(
            r["commands"]["app-server approval command"],
            "protocol.approval.command"
        );
        assert_eq!(
            r["commands"]["app-server approval file-change"],
            "protocol.approval.file_change"
        );
        assert_eq!(
            r["commands"]["app-server approval permissions"],
            "protocol.approval.permissions"
        );
        assert_eq!(
            r["commands"]["app-server subagents list"],
            "subagents.protocol.list"
        );
        assert_eq!(
            r["commands"]["app-server subagents activity"],
            "subagents.protocol.observe-activity"
        );
        assert_eq!(
            r["commands"]["app-server account read"],
            "protocol.account.read"
        );
        assert_eq!(
            r["commands"]["app-server model list"],
            "protocol.model.list"
        );
        assert_eq!(
            r["commands"]["app-server collaboration-mode list"],
            "protocol.collaboration_mode.list"
        );
        assert_eq!(
            r["commands"]["app-server account rate-limits"],
            "protocol.account.rate_limits.read"
        );
        assert_eq!(
            r["commands"]["app-server mcp status"],
            "protocol.mcp_server.status.list"
        );
        assert_eq!(
            r["commands"]["app-server skills list"],
            "protocol.skills.list"
        );
        assert_eq!(
            r["commands"]["app-server hooks session-start"],
            "hooks.session_start.inject_context"
        );
        assert_eq!(
            r["commands"]["app-server hooks user-prompt-submit"],
            "hooks.user_prompt_submit.inject_context"
        );
        assert_eq!(
            r["commands"]["app-server hooks pre-tool-use"],
            "hooks.pre_tool_use.veto"
        );
        assert_eq!(
            r["commands"]["app-server hooks session-end"],
            "hooks.session_end.observe"
        );
        assert_eq!(
            r["commands"]["app-server hooks pre-compact"],
            "hooks.pre_compact.veto"
        );
        assert_eq!(
            r["commands"]["app-server hooks subagent-start"],
            "hooks.subagent_start.observe"
        );
        assert_eq!(
            r["commands"]["app-server hooks subagent-stop"],
            "hooks.subagent_stop.observe"
        );
        assert_eq!(
            r["reference"]["launch.exec.instructions"]["command"],
            "cli exec"
        );
        assert_eq!(
            r["reference"]["launch.exec.instructions"]["parameter"],
            "instructions"
        );
        assert_eq!(
            r["reference"]["launch.control.model"]["command"],
            "cli launch"
        );
        assert_eq!(r["reference"]["launch.control.model"]["parameter"], "model");
        assert_eq!(
            r["reference"]["launch.control.effort"]["command"],
            "cli launch"
        );
        assert_eq!(
            r["reference"]["launch.control.effort"]["parameter"],
            "effort"
        );
        assert_eq!(
            r["reference"]["launch.control.resume"]["command"],
            "cli launch"
        );
        assert_eq!(
            r["reference"]["launch.control.resume"]["parameter"],
            "resume"
        );
        assert_eq!(
            r["reference"]["launch.control.fork"]["command"],
            "cli launch"
        );
        assert_eq!(r["reference"]["launch.control.fork"]["parameter"], "fork");
        assert_eq!(
            r["reference"]["launch.control.sandbox"]["command"],
            "cli launch"
        );
        assert_eq!(
            r["reference"]["launch.control.sandbox"]["parameter"],
            "sandbox"
        );
        assert_eq!(
            r["reference"]["launch.control.approval_policy"]["command"],
            "cli launch"
        );
        assert_eq!(
            r["reference"]["launch.control.approval_policy"]["parameter"],
            "approval-policy"
        );
        assert_eq!(r["reference"]["session.thread.list"]["available"], true);
        assert_eq!(r["reference"]["session.thread.read"]["available"], true);
        assert_eq!(
            r["reference"]["session.thread.turns.list"]["available"],
            true
        );
        assert_eq!(
            r["reference"]["session.thread.items.list"]["available"],
            true
        );
        assert_eq!(
            r["reference"]["session.thread.items.read"]["available"],
            true
        );
        assert_eq!(r["reference"]["subagents.protocol.list"]["available"], true);
        assert_eq!(r["reference"]["protocol.account.read"]["available"], true);
        assert_eq!(r["reference"]["protocol.model.list"]["available"], true);
        assert_eq!(
            r["reference"]["protocol.collaboration_mode.list"]["available"],
            true
        );
        assert_eq!(
            r["reference"]["protocol.account.rate_limits.read"]["available"],
            true
        );
        assert_eq!(
            r["reference"]["protocol.mcp_server.status.list"]["available"],
            true
        );
        assert_eq!(r["reference"]["protocol.skills.list"]["available"], true);
        assert_eq!(
            r["reference"]["hooks.session_start.inject_context"]["available"],
            true
        );
        assert_eq!(
            r["reference"]["hooks.user_prompt_submit.inject_context"]["available"],
            true
        );
        assert_eq!(
            r["reference"]["session.thread.loaded.list"]["available"],
            Value::Null
        );
        assert_eq!(
            r["reference"]["session.thread.loaded.list"]["requires_instance"],
            true
        );
        assert_eq!(
            r["reference"]["session.thread.compact.start"]["available"],
            Value::Null
        );
        assert_eq!(
            r["reference"]["session.thread.compact.start"]["requires_instance"],
            true
        );
        assert_eq!(
            r["reference"]["session.thread.background_terminals.list"]["available"],
            Value::Null
        );
        assert_eq!(
            r["reference"]["session.thread.background_terminals.list"]["requires_instance"],
            true
        );
        assert_eq!(
            r["reference"]["protocol.turn.steer"]["available"],
            Value::Null
        );
        assert_eq!(
            r["reference"]["protocol.turn.steer"]["requires_instance"],
            true
        );
        assert_eq!(
            r["reference"]["protocol.turn.interrupt"]["available"],
            Value::Null
        );
        assert_eq!(
            r["reference"]["protocol.turn.interrupt"]["requires_instance"],
            true
        );
        assert_eq!(
            r["reference"]["protocol.turn.status"]["available"],
            Value::Null
        );
        assert_eq!(
            r["reference"]["protocol.turn.status"]["requires_instance"],
            true
        );
        assert_eq!(
            r["reference"]["protocol.turn.start"]["available"],
            Value::Null
        );
        assert_eq!(
            r["reference"]["protocol.turn.start"]["requires_instance"],
            true
        );
        assert_eq!(
            r["reference"]["protocol.turn.events"]["available"],
            Value::Null
        );
        assert_eq!(
            r["reference"]["protocol.turn.events"]["requires_instance"],
            true
        );
        assert_eq!(
            r["reference"]["session.event.thread.token_usage.updated"]["available"],
            Value::Null
        );
        assert_eq!(
            r["reference"]["session.event.thread.token_usage.updated"]["requires_instance"],
            true
        );
        assert_eq!(
            r["reference"]["subagents.protocol.observe-activity"]["available"],
            Value::Null
        );
        assert_eq!(
            r["reference"]["subagents.protocol.observe-activity"]["requires_instance"],
            true
        );
    }

    #[test]
    fn parse_version_and_gating() {
        assert_eq!(parse_version("codex-cli 0.179.0\n").unwrap(), "0.179.0");
        assert_eq!(parse_version("codex 0.179.0").unwrap(), "0.179.0");
        assert_eq!(parse_version("0.179.0\n").unwrap(), "0.179.0");
        assert!(parse_version("").is_err());
        assert!(parse_version("garbage").is_err());
        assert!(parse_version("codex-cli 0.179.0 extra").is_err());
        assert!(parse_version("unexpected output string").is_err());
        assert!(require_target_version(TARGET).is_ok());
        assert!(require_target_version("0.178.0").is_err());
    }

    #[test]
    fn registry_has_unique_implemented_bindings_and_valid_contracts() {
        let mut names = std::collections::BTreeSet::new();
        let mut commands = std::collections::BTreeSet::new();
        let mut contracts_by_path = std::collections::BTreeMap::new();
        for &(group, ops) in GROUPS {
            assert!(!ops.is_empty(), "empty group `{group}`");
        }
        for op in GROUPS.iter().flat_map(|(_, ops)| ops.iter()) {
            assert!(op.implemented(), "unimplemented entry {}", op.name);
            if let Some(contract) = op.contract {
                assert!(
                    contract.path == "capabilities"
                        || contract.path.starts_with("cli ")
                        || contract.path.starts_with("app-server ")
                        || contract.path.starts_with("process "),
                    "unprefixed codex command path: {}",
                    contract.path
                );
                assert!(commands.insert(contract.path));
                contracts_by_path.insert(contract.path, contract);
                contract.parser().debug_assert();
            }
            assert!(
                op.parameter.is_some() ^ op.contract.is_some(),
                "{}",
                op.name
            );
            let mut ids = std::collections::BTreeSet::new();
            for route in op.implementation.iter().copied() {
                assert!(ids.insert(route.id));
            }
            assert!(names.insert(op.name), "duplicate operation {}", op.name);
            assert!(!op.name.is_empty() && !op.name.contains(char::is_whitespace));
            assert!(
                !op.source.trim().is_empty() && !op.usage.trim().is_empty(),
                "{}",
                op.name
            );
        }
        for op in super::super::operations() {
            if let Some(param) = op.parameter {
                let parent = op.parent.expect("parameter missing parent");
                let contract = contracts_by_path
                    .get(parent)
                    .unwrap_or_else(|| panic!("unknown parent `{parent}` for {}", op.name));
                contract
                    .parser()
                    .mut_arg(param, |arg| arg.help(op.usage))
                    .debug_assert();
            }
        }
        let r = report(TARGET);
        assert_eq!(r["reference"].as_object().unwrap().len(), names.len());
        assert_eq!(
            r["counts"],
            json!({"commands": commands.len(), "implemented": names.len()})
        );
    }

    #[test]
    fn version_gated_route_rejects_mismatched_revision() {
        let route = Implementation {
            id: "rpc",
            interface: "App Server",
            custom: false,
            target: Target::Socket("thread/list"),
            tested: None,
        };
        let (ok, reason) = Access {
            installed: Some("0.178.0"),
            socket: None,
        }
        .eligible(&route);
        assert_eq!(ok, Some(false));
        assert_eq!(reason, Some("unsupported Codex revision"));
    }
}
