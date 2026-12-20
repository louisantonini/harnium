use super::{Access, GROUPS, NAME, TARGET};
use crate::core::contract::*;
use crate::core::inventory;
use crate::core::{Implementation, Operation, Output, Target};
use serde_json::{Value, json};

// Evidence is pinned independently of the rolling target. Changing TARGET cannot renew it.
const TESTED: &str = "0.179.0";
pub const CAPABILITIES: Operation = Operation::new(
    "capabilities",
    "Report version, coverage and session availability as JSON",
    "codex --version and adapter registry",
    &Implementation::native(Target::Global(|_args| {
        let installed = super::installed()?;
        Ok(Output::Json(report(&installed)))
    }))
    .tested_on("0.179.0", "tests/codex.py", "native CLI"),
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
        "tested_version": TESTED,
        "limits": [
            "Discovery can list same-user processes. Live thread control requires a compatible App Server socket and a loaded thread.",
            "Verification covers the version, platform and fixture recorded on each route. Launch hooks apply to the child process.",
            "Sources describe the reference revision (rust-v0.179.0). Discovery is incomplete."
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

    #[test]
    fn another_version_does_not_inherit_verification() {
        let r = report("0.178.0");
        assert_eq!(r["version_match"], false);
        assert_eq!(r["counts"]["verified"], 0);
        assert_eq!(r["counts"]["implemented"], 48);
        assert_eq!(r["reference"]["capabilities"]["verified"], false);
        assert_eq!(r["reference"]["launch.interactive"]["implemented"], true);
        assert_eq!(r["reference"]["launch.interactive"]["verified"], false);
        assert_eq!(r["reference"]["launch.interactive"]["available"], true);
        assert_eq!(r["reference"]["launch.control.model"]["implemented"], true);
        assert_eq!(r["reference"]["launch.control.model"]["verified"], false);
        assert_eq!(r["reference"]["launch.control.model"]["available"], true);
        assert_eq!(r["reference"]["launch.control.effort"]["implemented"], true);
        assert_eq!(r["reference"]["launch.control.effort"]["verified"], false);
        assert_eq!(r["reference"]["launch.control.effort"]["available"], true);
        assert_eq!(r["reference"]["launch.control.resume"]["implemented"], true);
        assert_eq!(r["reference"]["launch.control.resume"]["verified"], false);
        assert_eq!(r["reference"]["launch.control.resume"]["available"], true);
        assert_eq!(r["reference"]["launch.control.fork"]["implemented"], true);
        assert_eq!(r["reference"]["launch.control.fork"]["verified"], false);
        assert_eq!(r["reference"]["launch.control.fork"]["available"], true);
        assert_eq!(
            r["reference"]["launch.control.sandbox"]["implemented"],
            true
        );
        assert_eq!(r["reference"]["launch.control.sandbox"]["verified"], false);
        assert_eq!(r["reference"]["launch.control.sandbox"]["available"], true);
        assert_eq!(
            r["reference"]["launch.control.approval_policy"]["implemented"],
            true
        );
        assert_eq!(
            r["reference"]["launch.control.approval_policy"]["verified"],
            false
        );
        assert_eq!(
            r["reference"]["launch.control.approval_policy"]["available"],
            true
        );
        assert_eq!(r["reference"]["session.thread.list"]["implemented"], true);
        assert_eq!(r["reference"]["session.thread.list"]["verified"], false);
        assert_eq!(r["reference"]["session.thread.list"]["available"], false);
        assert_eq!(r["reference"]["session.thread.read"]["implemented"], true);
        assert_eq!(r["reference"]["session.thread.read"]["verified"], false);
        assert_eq!(r["reference"]["session.thread.read"]["available"], false);
        for op_name in [
            "session.thread.turns.list",
            "session.thread.items.list",
            "session.thread.items.read",
        ] {
            assert_eq!(r["reference"][op_name]["implemented"], true);
            assert_eq!(r["reference"][op_name]["verified"], false);
            assert_eq!(r["reference"][op_name]["available"], false);
        }
        assert_eq!(
            r["reference"]["session.thread.loaded.list"]["implemented"],
            true
        );
        assert_eq!(
            r["reference"]["session.thread.loaded.list"]["verified"],
            false
        );
        assert_eq!(
            r["reference"]["session.thread.loaded.list"]["available"],
            false
        );
        assert_eq!(
            r["reference"]["session.thread.compact.start"]["implemented"],
            true
        );
        assert_eq!(
            r["reference"]["session.thread.compact.start"]["verified"],
            false
        );
        assert_eq!(
            r["reference"]["session.thread.compact.start"]["available"],
            false
        );
        assert_eq!(
            r["reference"]["session.thread.background_terminals.list"]["implemented"],
            true
        );
        assert_eq!(
            r["reference"]["session.thread.background_terminals.list"]["verified"],
            false
        );
        assert_eq!(
            r["reference"]["session.thread.background_terminals.list"]["available"],
            false
        );
        assert_eq!(r["reference"]["protocol.turn.steer"]["implemented"], true);
        assert_eq!(r["reference"]["protocol.turn.steer"]["verified"], false);
        assert_eq!(r["reference"]["protocol.turn.steer"]["available"], false);
        assert_eq!(
            r["reference"]["protocol.turn.interrupt"]["implemented"],
            true
        );
        assert_eq!(r["reference"]["protocol.turn.interrupt"]["verified"], false);
        assert_eq!(
            r["reference"]["protocol.turn.interrupt"]["available"],
            false
        );
        assert_eq!(r["reference"]["protocol.turn.status"]["implemented"], true);
        assert_eq!(r["reference"]["protocol.turn.status"]["verified"], false);
        assert_eq!(r["reference"]["protocol.turn.status"]["available"], false);
        assert_eq!(r["reference"]["protocol.turn.start"]["implemented"], true);
        assert_eq!(r["reference"]["protocol.turn.start"]["verified"], false);
        assert_eq!(r["reference"]["protocol.turn.start"]["available"], false);
        assert_eq!(r["reference"]["protocol.turn.events"]["implemented"], true);
        assert_eq!(r["reference"]["protocol.turn.events"]["verified"], false);
        assert_eq!(r["reference"]["protocol.turn.events"]["available"], false);
        assert_eq!(
            r["reference"]["session.event.thread.token_usage.updated"]["implemented"],
            true
        );
        assert_eq!(
            r["reference"]["session.event.thread.token_usage.updated"]["verified"],
            false
        );
        assert_eq!(
            r["reference"]["session.event.thread.token_usage.updated"]["available"],
            false
        );
        assert_eq!(r["reference"]["launch.exec"]["implemented"], true);
        assert_eq!(r["reference"]["launch.exec"]["verified"], false);
        assert_eq!(r["reference"]["launch.exec"]["available"], true);
        assert_eq!(
            r["reference"]["subagents.protocol.list"]["implemented"],
            true
        );
        assert_eq!(r["reference"]["subagents.protocol.list"]["verified"], false);
        assert_eq!(
            r["reference"]["subagents.protocol.list"]["available"],
            false
        );
        assert_eq!(
            r["reference"]["subagents.protocol.observe-activity"]["implemented"],
            true
        );
        assert_eq!(
            r["reference"]["subagents.protocol.observe-activity"]["verified"],
            false
        );
        assert_eq!(
            r["reference"]["subagents.protocol.observe-activity"]["available"],
            false
        );
        assert_eq!(r["reference"]["protocol.account.read"]["implemented"], true);
        assert_eq!(r["reference"]["protocol.account.read"]["verified"], false);
        assert_eq!(r["reference"]["protocol.account.read"]["available"], false);
        assert_eq!(r["reference"]["protocol.model.list"]["implemented"], true);
        assert_eq!(r["reference"]["protocol.model.list"]["verified"], false);
        assert_eq!(r["reference"]["protocol.model.list"]["available"], false);
        assert_eq!(
            r["reference"]["protocol.collaboration_mode.list"]["implemented"],
            true
        );
        assert_eq!(
            r["reference"]["protocol.collaboration_mode.list"]["verified"],
            false
        );
        assert_eq!(
            r["reference"]["protocol.collaboration_mode.list"]["available"],
            false
        );
        assert_eq!(r["reference"]["protocol.skills.list"]["implemented"], true);
        assert_eq!(r["reference"]["protocol.skills.list"]["verified"], false);
        assert_eq!(r["reference"]["protocol.skills.list"]["available"], false);
        assert_eq!(
            r["reference"]["protocol.account.rate_limits.read"]["implemented"],
            true
        );
        assert_eq!(
            r["reference"]["protocol.account.rate_limits.read"]["verified"],
            false
        );
        assert_eq!(
            r["reference"]["protocol.account.rate_limits.read"]["available"],
            false
        );
        assert_eq!(
            r["reference"]["hooks.session_start.inject_context"]["implemented"],
            true
        );
        assert_eq!(
            r["reference"]["hooks.session_start.inject_context"]["verified"],
            false
        );
        assert_eq!(
            r["reference"]["hooks.session_start.inject_context"]["available"],
            false
        );
        assert_eq!(
            r["reference"]["hooks.user_prompt_submit.inject_context"]["implemented"],
            true
        );
        assert_eq!(
            r["reference"]["hooks.user_prompt_submit.inject_context"]["verified"],
            false
        );
        assert_eq!(
            r["reference"]["hooks.user_prompt_submit.inject_context"]["available"],
            false
        );
        assert_eq!(
            r["reference"]["protocol.mcp_server.status.list"]["implemented"],
            true
        );
        assert_eq!(
            r["reference"]["protocol.mcp_server.status.list"]["verified"],
            false
        );
        assert_eq!(
            r["reference"]["protocol.mcp_server.status.list"]["available"],
            false
        );
    }

    #[test]
    fn target_version_reports_matching_evidence() {
        let r = report(TARGET);
        assert_eq!(r["version_match"], true);
        assert_eq!(r["harness"], "codex");
        assert_eq!(r["counts"]["commands"], 41);
        assert_eq!(r["counts"]["implemented"], 48);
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
            r["reference"]["session.thread.background_terminals.clean"]["implemented"],
            false
        );
        assert_eq!(
            r["reference"]["session.thread.background_terminals.terminate"]["implemented"],
            false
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
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            assert_eq!(r["counts"]["verified"], 48);
            assert_eq!(r["reference"]["capabilities"]["verified"], true);
            assert_eq!(r["reference"]["launch.interactive"]["verified"], true);
            assert_eq!(r["reference"]["launch.control.model"]["verified"], true);
            assert_eq!(r["reference"]["launch.control.effort"]["verified"], true);
            assert_eq!(r["reference"]["launch.control.resume"]["verified"], true);
            assert_eq!(r["reference"]["launch.control.fork"]["verified"], true);
            assert_eq!(r["reference"]["launch.control.sandbox"]["verified"], true);
            assert_eq!(
                r["reference"]["launch.control.approval_policy"]["verified"],
                true
            );
            assert_eq!(r["reference"]["launch.exec"]["verified"], true);
            assert_eq!(r["reference"]["session.thread.list"]["verified"], true);
            assert_eq!(r["reference"]["session.thread.read"]["verified"], true);
            assert_eq!(
                r["reference"]["session.thread.turns.list"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["session.thread.items.list"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["session.thread.items.read"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["session.thread.loaded.list"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["session.thread.compact.start"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["session.thread.background_terminals.list"]["verified"],
                true
            );
            assert_eq!(r["reference"]["protocol.turn.steer"]["verified"], true);
            assert_eq!(r["reference"]["protocol.turn.interrupt"]["verified"], true);
            assert_eq!(r["reference"]["protocol.turn.status"]["verified"], true);
            assert_eq!(r["reference"]["protocol.turn.start"]["verified"], true);
            assert_eq!(r["reference"]["protocol.turn.events"]["verified"], true);
            assert_eq!(
                r["reference"]["session.event.thread.token_usage.updated"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["protocol.tool.request_user_input.pending"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["protocol.tool.request_user_input"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["protocol.approval.pending"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["protocol.approval.command"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["protocol.approval.file_change"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["protocol.approval.permissions"]["verified"],
                true
            );
            assert_eq!(r["reference"]["subagents.protocol.list"]["verified"], true);
            assert_eq!(
                r["reference"]["subagents.protocol.observe-activity"]["verified"],
                true
            );
            assert_eq!(r["reference"]["protocol.account.read"]["verified"], true);
            assert_eq!(r["reference"]["protocol.model.list"]["verified"], true);
            assert_eq!(
                r["reference"]["protocol.collaboration_mode.list"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["protocol.account.rate_limits.read"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["protocol.mcp_server.status.list"]["verified"],
                true
            );
            assert_eq!(r["reference"]["protocol.skills.list"]["verified"], true);
            assert_eq!(
                r["reference"]["hooks.session_start.inject_context"]["verified"],
                true
            );
            assert_eq!(
                r["reference"]["hooks.user_prompt_submit.inject_context"]["verified"],
                true
            );
            for op_name in [
                "launch.exec.instructions",
                "instance.process.list",
                "session.thread.model.set",
                "protocol.turn.events.stream",
                "hooks.pre_tool_use.veto",
                "hooks.session_end.observe",
                "hooks.pre_compact.veto",
                "hooks.subagent_start.observe",
                "hooks.subagent_stop.observe",
            ] {
                assert_eq!(r["reference"][op_name]["implemented"], true, "{op_name}");
                assert_eq!(r["reference"][op_name]["verified"], true, "{op_name}");
            }
        } else {
            assert_eq!(r["counts"]["verified"], 0);
        }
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
    fn inventory_has_unique_names_and_checked_handlers() {
        let mut names = std::collections::BTreeSet::new();
        let mut commands = std::collections::BTreeSet::new();
        let mut contracts_by_path = std::collections::BTreeMap::new();
        for op in GROUPS.iter().flat_map(|(_, ops)| ops.iter()) {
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
            assert_eq!(
                op.implemented(),
                op.parameter.is_some() ^ op.contract.is_some(),
                "{}",
                op.name
            );
            let mut ids = std::collections::BTreeSet::new();
            for route in op.implementation.iter().copied() {
                assert!(ids.insert(route.id));
                if let Some(e) = &route.tested {
                    assert!(!e.scope.is_empty());
                    assert!(
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join(e.test)
                            .is_file(),
                        "{}",
                        e.test
                    );
                }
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
