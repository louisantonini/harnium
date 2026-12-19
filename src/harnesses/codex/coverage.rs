use super::{Access, GROUPS, NAME, TARGET};
use crate::core::contract::*;
use crate::core::{CONTRACT_VERSION, Implementation, Operation, Output, Target};
use serde_json::{Map, Value, json};

// Evidence is pinned independently of the rolling target. Changing TARGET cannot renew it.
const TESTED: &str = "0.179.0";
const OVERLAPS: &[(&str, &str, &str)] = &[
    (
        "launch.auth.login",
        "protocol.account.login.start",
        "Compare CLI OAuth/API-key login with App Server account/login/start.",
    ),
    (
        "launch.auth.status",
        "protocol.account.read",
        "Compare CLI login status output with App Server account/read.",
    ),
    (
        "launch.auth.logout",
        "protocol.account.logout",
        "Compare CLI logout with App Server account/logout.",
    ),
    (
        "launch.features.list",
        "protocol.experimental_feature.list",
        "Compare CLI features list with App Server experimentalFeature/list.",
    ),
    (
        "launch.plugin.list",
        "protocol.plugin.list",
        "Compare CLI plugin list with App Server plugin/list.",
    ),
    (
        "launch.plugin.add",
        "protocol.plugin.install",
        "Compare CLI plugin add with App Server plugin/install.",
    ),
    (
        "launch.plugin.remove",
        "protocol.plugin.uninstall",
        "Compare CLI plugin remove with App Server plugin/uninstall.",
    ),
    (
        "launch.mcp.list",
        "protocol.mcp_server.status.list",
        "Compare CLI mcp list with App Server mcpServerStatus/list.",
    ),
    (
        "launch.mcp.login",
        "protocol.mcp_server.oauth.login",
        "Compare CLI mcp login with App Server mcpServer/oauth/login.",
    ),
    (
        "launch.debug.models",
        "protocol.model.list",
        "Compare CLI debug models with App Server model/list.",
    ),
    (
        "launch.agents",
        "interactive.command.agents",
        "Compare codex agents launch mode with in-session /agents command.",
    ),
    (
        "launch.exec.subagents",
        "subagents.config.enable",
        "Compare exec --subagents/--no-subagents launch flag with config/feature toggles.",
    ),
    (
        "launch.control.resume",
        "session.thread.resume",
        "Compare interactive launch --resume handoff with App Server thread/resume and CLI resume.",
    ),
    (
        "launch.control.fork",
        "session.thread.fork",
        "Compare interactive launch --fork handoff with App Server thread/fork and CLI fork.",
    ),
    (
        "session.thread.start",
        "interactive.command.new",
        "Compare thread/start with in-session /new (including managed worktree checkout picker).",
    ),
    (
        "session.thread.resume",
        "interactive.command.resume",
        "Compare thread/resume and CLI resume with in-session /resume.",
    ),
    (
        "session.thread.fork",
        "interactive.command.fork",
        "Compare thread/fork and CLI fork with in-session /fork.",
    ),
    (
        "session.thread.name.set",
        "interactive.command.rename",
        "Compare thread/name/set with in-session /rename prompt and inline rename.",
    ),
    (
        "session.thread.background_terminals.list",
        "interactive.command.ps",
        "Compare App Server thread/backgroundTerminals/list with in-session /ps local process display.",
    ),
    (
        "protocol.review.start",
        "interactive.command.review",
        "Compare App Server review/start with in-session /review picker and inline custom review.",
    ),
    (
        "protocol.mcp_server.status.list",
        "interactive.command.mcp",
        "Compare App Server mcpServerStatus/list (and mcpServer/oauth/login) with in-session /mcp command.",
    ),
    (
        "protocol.windows_sandbox.setup_start",
        "interactive.command.setup-default-sandbox",
        "Compare App Server windowsSandbox/setupStart with Windows-only in-session /setup-default-sandbox.",
    ),
    (
        "protocol.turn.interrupt",
        "interactive.key.chat.interrupt-turn",
        "Compare App Server turn/interrupt with interactive TUI interrupt keybinding.",
    ),
    (
        "subagents.protocol.direct-input",
        "protocol.turn.start",
        "Compare subagent-targeted turn submission with general turn/start and turn/steer.",
    ),
    (
        "subagents.protocol.read",
        "session.thread.read",
        "Compare subagent thread inspection with general thread/read and thread/resume.",
    ),
    (
        "subagents.protocol.inject-mail",
        "session.thread.inject_items",
        "Compare inter-agent mailbox injection with general thread/inject_items.",
    ),
    (
        "subagents.roles.import",
        "protocol.external_agent_config.import",
        "Compare subagent role import with general externalAgentConfig/detect and import.",
    ),
];

pub const CAPABILITIES: Operation = Operation::new(
    "capabilities",
    "Report version, coverage and session availability as JSON",
    "codex --version and adapter registry",
    &[Implementation::native(Target::Global(|_args| {
        let installed = super::installed()?;
        Ok(Output::Json(report(&installed)))
    }))
    .tested_on("0.179.0", "tests/codex.py", "native CLI")],
)
.bind(Contract::read("capabilities", Vec::new, Shape::Object(&[])));

fn describe(op: &Operation, group: &str, installed: &str) -> Value {
    let mut available = Some(false);
    let mut verified = false;
    let mut routes = Vec::new();
    for route in op.implementations {
        let (eligible, reason) = Access {
            installed: Some(installed),
            socket: None,
        }
        .eligible(route);
        let evidence = route.tested.as_ref();
        if available != Some(true) && eligible != Some(false) {
            available = eligible;
        }
        let checked = installed == TARGET
            && evidence.is_some_and(|e| e.version == installed)
            && cfg!(all(target_os = "macos", target_arch = "aarch64"));
        verified |= checked;
        let target = match route.target {
            Target::Global(_) => "global",
            Target::Library(_) => "app_server_stdio",
            Target::Session { .. } => "listed_instance",
            Target::Socket(_) => "app_server",
        };
        routes.push(json!({
            "id": route.id, "interface": route.interface, "custom": route.custom,
            "access": target, "observation": Value::Null,
            "requires_instance": matches!(route.target, Target::Session { .. } | Target::Socket(_)),
            "tested_version": evidence.map(|e| e.version),
            "test": evidence.map(|e| e.test), "scope": evidence.map(|e| e.scope),
            "verified": checked, "available": eligible, "reason": reason,
        }));
    }
    let interface = match routes.as_slice() {
        [one] => one["interface"].clone(),
        _ => Value::Null,
    };
    let requires_instance = op
        .implemented()
        .then(|| routes.iter().all(|r| r["requires_instance"] == true));
    json!({
        "group": group, "source": op.source, "usage": op.usage,
        "contract": op.contract.map(|s| s.describe()), "parameter": op.parameter,
        "command": op.contract.map(|s| s.path).or(op.parameter.map(|_| "launch")),
        "interface": interface, "implemented": op.implemented(),
        "verified": verified, "available": available,
        "requires_instance": requires_instance, "implementations": routes
    })
}

pub(crate) fn report(installed: &str) -> Value {
    let mut operations = Map::new();
    let mut reference = Map::new();
    let mut groups = Map::new();
    for &(group, entries) in GROUPS {
        let total = groups
            .get(group)
            .and_then(Value::as_u64)
            .unwrap_or_default()
            + entries.len() as u64;
        groups.insert(group.into(), json!(total));
        for op in entries {
            if let Some(contract) = op.contract {
                operations.insert(contract.path.into(), json!(op.name));
            }
            reference.insert(op.name.into(), describe(op, group, installed));
        }
    }
    for &(canonical, id, usage, source) in super::capabilities::interactive::INVOCATIONS {
        if let Some(entry) = reference.get_mut(canonical).and_then(Value::as_object_mut) {
            let invocations = entry
                .entry("invocations")
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(list) = invocations.as_array_mut() {
                list.push(json!({
                    "id": id,
                    "usage": usage,
                    "source": source,
                }));
            }
        }
    }
    let mut access = Map::new();
    for (name, entry) in &reference {
        for route in entry["implementations"].as_array().unwrap() {
            let key = route["access"].as_str().unwrap();
            let status = access.entry(key).or_insert_with(|| json!({}));
            if route["verified"] == true || status.get(name).is_none() {
                status[name] = route["verified"].clone();
            }
        }
    }
    let verified = reference
        .values()
        .filter(|entry| entry["verified"] == true)
        .count();
    json!({
        "contract_version": CONTRACT_VERSION, "harness": NAME,
        "installed_version": installed, "reference_version": TARGET,
        "version_match": installed == TARGET, "coverage": "minimal",
        "interface": "native CLI",
        "counts_provisional": true,
        "unresolved_overlaps": OVERLAPS.iter().map(|(a, b, question)| json!({"operations": [a, b], "question": question})).collect::<Vec<_>>(),
        "counts": {
            "known": reference.len(),
            "commands": operations.len(),
            "implemented": reference.values().filter(|v| v["implemented"] == true).count(),
            "verified": verified
        },
        "verification_by_access": access, "groups": groups, "commands": operations, "reference": reference,
        "checked_hooks": [],
        "hook_checks": [],
        "tested_platform": "macOS arm64", "tested_version": TESTED,
        "limits": [
            "Implemented operations are capabilities discovery, interactive launch (launch.interactive), guarded launch controls (--model, --effort, --resume, --fork, --sandbox, --approval-policy), typed non-interactive exec (launch.exec), persisted session listing/reading (session.thread.list, session.thread.read), paged turn/item snapshot recovery (session.thread.turns.list, session.thread.items.list, session.thread.items.read), read-only parent-scoped subagent discovery (subagents.protocol.list), read-only sanitised account status inspection (protocol.account.read, refreshToken=false), read-only model catalog listing (protocol.model.list), read-only collaboration mode preset listing (protocol.collaboration_mode.list), read-only project-scoped skill discovery (protocol.skills.list), account rate-limit inspection (protocol.account.rate_limits.read), and explicit-home SessionStart/UserPromptSubmit context hook registration (hooks.session_start.inject_context, hooks.user_prompt_submit.inject_context) over a disposable stdio App Server, plus read-only loaded thread discovery (session.thread.loaded.list), thread-scoped token usage observation (session.event.thread.token_usage.updated), read-only active turn status inspection (protocol.turn.status), ordinary once-only command/file-change and turn-scoped permissions approvals (protocol.approval.pending, protocol.approval.command, protocol.approval.file_change, protocol.approval.permissions), guarded pending user input discovery and exact-ID replies, bounded turn observation (protocol.turn.events), bounded subagent activity observation (subagents.protocol.observe-activity), idle loaded thread turn start (protocol.turn.start), and explicitly targeted live turn steering and interruption (protocol.turn.steer, protocol.turn.interrupt) over an explicitly targeted local daemon socket (no auto-start or live user daemon access); other live App Server operations, remaining hooks, interactive TUI controls, and remaining subagent operations remain unimplemented.",
            "Verification is scoped to the exercised implementation and fixture. Interactive launch, --model, --resume, --fork, --sandbox, and --approval-policy handoffs are verified in a disposable isolated PTY with a local mock provider and no live model requests (handoff does not claim turn delivery); --effort handoff is verified in a disposable isolated PTY against a local fake Responses endpoint confirming the emitted reasoning effort; non-interactive exec is verified against a local mock Responses endpoint; persisted session reads, paged turn/item snapshot recovery, parent-scoped subagent discovery, and project-scoped skill discovery are verified against isolated local Codex fixtures with cross-project isolation, parent-child linkage, and experimental gating checks (persisted snapshots are not event replay); sanitised account status inspection (protocol.account.read) is verified against isolated local Codex and mock App Server fixtures with refreshToken=false and zero live account or network access; model catalog listing and collaboration mode preset listing are verified against isolated local-only Codex provider fixtures with pagination, supported reasoning effort, and experimentalApi gating checks; account rate-limit inspection is verified via disposable stdio App Server against an isolated local mock ChatGPT usage backend with fake credentials; SessionStart and UserPromptSubmit context hook registration, explicit opt-in trust approval, readback, and model-input delivery are verified against an isolated local Codex config and fake Responses endpoint; loaded daemon thread discovery, thread-scoped token usage observation, read-only active turn status inspection, guarded command/file-change/permissions approvals and user input on waiting threads, bounded observation via thread/resume on loaded threads (turn events and subagent activity with multi_agent_v2), idle-thread turn start, and live turn steer/interrupt controls are verified against an owned temporary isolated Codex daemon socket with a fake local Responses endpoint. Native passthrough alone earns no coverage.",
            "Sources describe the reference revision (rust-v0.179.0). Cross-interface overlaps remain provisional until contracts are implemented and compared."
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::super::{operations, parse_version, require_target_version};
    use super::*;

    #[test]
    fn another_version_does_not_inherit_verification() {
        let r = report("0.178.0");
        assert_eq!(r["version_match"], false);
        assert_eq!(r["counts"]["verified"], 0);
        assert_eq!(r["counts"]["implemented"], 39);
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
        assert_eq!(r["counts"]["commands"], 33);
        assert_eq!(r["counts"]["implemented"], 39);
        assert_eq!(r["commands"]["launch"], "launch.interactive");
        assert_eq!(r["commands"]["exec"], "launch.exec");
        assert_eq!(r["commands"]["session list"], "session.thread.list");
        assert_eq!(r["commands"]["session read"], "session.thread.read");
        assert_eq!(r["commands"]["session turns"], "session.thread.turns.list");
        assert_eq!(r["commands"]["session items"], "session.thread.items.list");
        assert_eq!(
            r["commands"]["session items read"],
            "session.thread.items.read"
        );
        assert_eq!(
            r["commands"]["session loaded"],
            "session.thread.loaded.list"
        );
        assert_eq!(
            r["commands"]["session token-usage"],
            "session.event.thread.token_usage.updated"
        );
        assert_eq!(
            r["commands"]["session compact"],
            "session.thread.compact.start"
        );
        assert_eq!(
            r["commands"]["session background-terminals list"],
            "session.thread.background_terminals.list"
        );
        assert_eq!(r["commands"]["turn steer"], "protocol.turn.steer");
        assert_eq!(r["commands"]["turn interrupt"], "protocol.turn.interrupt");
        assert_eq!(r["commands"]["turn status"], "protocol.turn.status");
        assert_eq!(r["commands"]["turn start"], "protocol.turn.start");
        assert_eq!(r["commands"]["turn events"], "protocol.turn.events");
        assert_eq!(
            r["commands"]["user-input pending"],
            "protocol.tool.request_user_input.pending"
        );
        assert_eq!(
            r["commands"]["user-input reply"],
            "protocol.tool.request_user_input"
        );
        assert_eq!(
            r["commands"]["approval pending"],
            "protocol.approval.pending"
        );
        assert_eq!(
            r["commands"]["approval command"],
            "protocol.approval.command"
        );
        assert_eq!(
            r["commands"]["approval file-change"],
            "protocol.approval.file_change"
        );
        assert_eq!(
            r["commands"]["approval permissions"],
            "protocol.approval.permissions"
        );
        assert_eq!(r["commands"]["subagents list"], "subagents.protocol.list");
        assert_eq!(
            r["commands"]["subagents activity"],
            "subagents.protocol.observe-activity"
        );
        assert_eq!(r["commands"]["account read"], "protocol.account.read");
        assert_eq!(r["commands"]["model list"], "protocol.model.list");
        assert_eq!(
            r["commands"]["collaboration-mode list"],
            "protocol.collaboration_mode.list"
        );
        assert_eq!(
            r["commands"]["account rate-limits"],
            "protocol.account.rate_limits.read"
        );
        assert_eq!(
            r["commands"]["mcp status"],
            "protocol.mcp_server.status.list"
        );
        assert_eq!(r["commands"]["skills list"], "protocol.skills.list");
        assert_eq!(
            r["commands"]["hooks session-start"],
            "hooks.session_start.inject_context"
        );
        assert_eq!(
            r["commands"]["hooks user-prompt-submit"],
            "hooks.user_prompt_submit.inject_context"
        );
        assert_eq!(r["reference"]["launch.control.model"]["command"], "launch");
        assert_eq!(r["reference"]["launch.control.model"]["parameter"], "model");
        assert_eq!(r["reference"]["launch.control.effort"]["command"], "launch");
        assert_eq!(
            r["reference"]["launch.control.effort"]["parameter"],
            "effort"
        );
        assert_eq!(r["reference"]["launch.control.resume"]["command"], "launch");
        assert_eq!(
            r["reference"]["launch.control.resume"]["parameter"],
            "resume"
        );
        assert_eq!(r["reference"]["launch.control.fork"]["command"], "launch");
        assert_eq!(r["reference"]["launch.control.fork"]["parameter"], "fork");
        assert_eq!(
            r["reference"]["launch.control.sandbox"]["command"],
            "launch"
        );
        assert_eq!(
            r["reference"]["launch.control.sandbox"]["parameter"],
            "sandbox"
        );
        assert_eq!(
            r["reference"]["launch.control.approval_policy"]["command"],
            "launch"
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
            assert_eq!(r["counts"]["verified"], 39);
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
        for op in operations() {
            if let Some(contract) = op.contract {
                assert!(commands.insert(contract.path));
                contract.parser().debug_assert();
            }
            assert_eq!(
                op.implemented(),
                op.parameter.is_some() ^ op.contract.is_some(),
                "{}",
                op.name
            );
            let mut ids = std::collections::BTreeSet::new();
            for route in op.implementations {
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
        let r = report(TARGET);
        assert_eq!(r["reference"].as_object().unwrap().len(), names.len());
        let mut overlap_pairs = std::collections::BTreeSet::new();
        for (a, b, question) in OVERLAPS {
            assert_ne!(a, b, "self-overlap: {a}");
            assert!(
                !question.trim().is_empty(),
                "empty overlap question: {a}, {b}"
            );
            assert!(
                names.contains(a) && names.contains(b),
                "missing overlap pair: {a}, {b}"
            );
            let pair = if a <= b { (*a, *b) } else { (*b, *a) };
            assert!(
                overlap_pairs.insert(pair),
                "duplicate overlap pair: {a}, {b}"
            );
        }
    }

    #[test]
    fn interactive_invocations_overlaps_and_counts_are_consistent() {
        let names: std::collections::BTreeSet<&str> = operations().map(|op| op.name).collect();
        let r = report(TARGET);
        let reference = r["reference"].as_object().unwrap();

        assert_eq!(r["counts_provisional"], true);
        assert_eq!(r["counts"]["known"], reference.len());
        let mut ids = std::collections::BTreeSet::new();
        for &(canonical, id, usage, source) in super::super::capabilities::interactive::INVOCATIONS
        {
            assert!(names.contains(canonical));
            assert!(ids.insert(id) && !names.contains(id));
            assert!(
                reference[canonical]["invocations"]
                    .as_array()
                    .unwrap()
                    .contains(&json!({"id": id, "usage": usage, "source": source}))
            );
        }

        for (canonical, redundant) in [
            (
                "session.thread.compact.start",
                "interactive.command.compact",
            ),
            (
                "session.thread.background_terminals.clean",
                "interactive.command.stop",
            ),
            (
                "session.thread.shell_command",
                "interactive.input.shell-escape",
            ),
        ] {
            let invocations = reference[canonical]["invocations"].as_array().unwrap();
            assert_eq!(invocations.len(), 1);
            assert_eq!(invocations[0]["id"], redundant);
            assert!(!reference.contains_key(redundant));
            assert!(!OVERLAPS.iter().any(|(a, b, _)| {
                (*a == canonical && *b == redundant) || (*a == redundant && *b == canonical)
            }));
        }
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

    #[test]
    fn prefer_eligible_provider_and_never_repeat_a_failed_call() {
        const DUAL: Operation = Operation::new(
            "example",
            "test",
            "fixture",
            &[
                Implementation {
                    id: "custom",
                    interface: "fixture",
                    custom: true,
                    target: Target::Global(|_| panic!("unexpected retry")),
                    tested: None,
                },
                Implementation::native(Target::Global(|_| Err("provider failed".into())))
                    .tested_on("0.179.0", "fixture", "fixture"),
            ],
        );
        assert_eq!(DUAL.select(|_| Ok(true)).unwrap().id, "cli");
        assert_eq!(DUAL.select(|r| Ok(r.custom)).unwrap().id, "custom");
        let err = super::super::dispatch(&DUAL, &[]).err().unwrap();
        assert_eq!(err.to_string(), "provider failed");
    }
}
