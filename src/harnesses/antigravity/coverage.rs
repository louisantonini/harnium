use super::{GROUPS, NAME, TARGET, installed};
use crate::core::{
    CONTRACT_VERSION, Implementation, Operation, Output, Target,
    contract::{Contract, Shape},
};
use serde_json::{Map, Value, json};

const INVOCATIONS: &[(&str, &str, &str, &str)] = &[
    (
        "launch.print",
        "launch.print.short",
        "Short CLI alias (-p) for --print",
        "agy --help · -p",
    ),
    (
        "launch.print",
        "launch.print.prompt",
        "Long CLI alias (--prompt) for --print",
        "agy --help · --prompt",
    ),
    (
        "acp.session.mode",
        "acp.session.mode.config-option",
        "Set ACP session mode via session/set_config_option (configId=mode)",
        "agy acp · session/set_config_option (configId=mode)",
    ),
    (
        "extensions.agent.list",
        "extensions.agent.list.singular",
        "Singular CLI alias (agy agent) for agents listing",
        "agy agent --help",
    ),
    (
        "extensions.plugin.list",
        "extensions.plugin.list.plural",
        "Plural CLI alias (agy plugins list) for plugin list",
        "agy plugins --help · list",
    ),
    (
        "extensions.plugin.validate",
        "extensions.plugin.validate.plural",
        "Plural CLI alias (agy plugins validate) for plugin validate",
        "agy plugins --help · validate",
    ),
];

const OVERLAPS: &[(&str, &str, &str)] = &[
    (
        "account.login",
        "acp.auth.authenticate",
        "Compare native CLI browser/code login with ACP authenticate (oauth-personal, gemini-api-key, agent-platform).",
    ),
    (
        "account.login",
        "acp.launch.login",
        "Compare agy login with agy acp --login terminal auth flow.",
    ),
    (
        "account.logout",
        "acp.auth.logout",
        "Compare agy logout with ACP logout capability.",
    ),
    (
        "account.logout",
        "interactive.command.logout",
        "Compare agy logout with in-session TUI /logout.",
    ),
    (
        "account.usage",
        "acp.turn.usage-command",
        "Compare agy usage quota windows with ACP /usage command output.",
    ),
    (
        "account.usage",
        "interactive.command.usage",
        "Compare agy usage quota windows with TUI /usage (/quota) panel.",
    ),
    (
        "models.list",
        "interactive.command.model",
        "Compare agy models listing with TUI /model selector and one-shot model prompt.",
    ),
    (
        "extensions.agent.list",
        "interactive.command.agents",
        "Compare agy agents listing with TUI /agents panel.",
    ),
    (
        "extensions.plugin.list",
        "interactive.command.plugin",
        "Compare agy plugin CLI subcommands with TUI /plugin panel and headless -p \"/plugin ...\".",
    ),
    (
        "extensions.mcp.register",
        "acp.session.mcp",
        "Compare persistent mcp_config.json/.mcp.json servers with per-session ACP mcpServers.",
    ),
    (
        "extensions.mcp.list",
        "interactive.command.mcp",
        "Compare agy mcp CLI subcommands with TUI /mcp panel.",
    ),
    (
        "launch.add-dir",
        "acp.session.additional-directories",
        "Compare CLI --add-dir workspace attachment with ACP additionalDirectories and agy acp --add-dir.",
    ),
    (
        "launch.add-dir",
        "interactive.command.add-dir",
        "Compare CLI --add-dir with in-session TUI /add-dir.",
    ),
    (
        "launch.effort",
        "acp.session.thought-level",
        "Compare CLI --effort with ACP session/set_config_option (thought_level/thinking_level).",
    ),
    (
        "launch.effort",
        "interactive.command.effort",
        "Compare CLI --effort with in-session TUI /effort.",
    ),
    (
        "launch.model",
        "acp.session.model",
        "Compare CLI --model launch override with connection-local ACP session model selection.",
    ),
    (
        "launch.mode",
        "acp.session.mode",
        "Compare CLI --mode launch setting with ACP session/set_config_option/set_mode.",
    ),
    (
        "launch.mode",
        "interactive.keybinding.cycle-mode",
        "Compare CLI --mode and ACP session mode with TUI mode-cycling keybinding.",
    ),
    (
        "launch.print",
        "launch.print.slash-commands",
        "Compare non-interactive LLM print turns with headless slash-command execution via agy --print \"/<cmd>\".",
    ),
    (
        "session.conversations.list",
        "acp.session.list",
        "Compare account-wide agy conversations list with project-scoped ACP session/list.",
    ),
    (
        "session.resume",
        "acp.session.resume",
        "Compare CLI --resume/--conversation launch handoff with ACP session/resume.",
    ),
    (
        "session.resume",
        "interactive.command.resume",
        "Compare CLI --resume handoff with TUI /resume conversation picker.",
    ),
    (
        "acp.session.fork",
        "interactive.command.fork",
        "Compare ACP session/fork with in-session TUI /fork (/branch).",
    ),
    (
        "acp.turn.cancel",
        "interactive.keybinding.escape",
        "Compare ACP session/cancel via local SIGINT with TUI Escape cancellation.",
    ),
    (
        "acp.permission.prompt",
        "interactive.panel.tool-confirmation",
        "Compare ACP session/request_permission stdin handling with TUI tool confirmation modal.",
    ),
    (
        "acp.elicitation.question",
        "interactive.panel.ask-question",
        "Compare ACP elicitation/create form requests with TUI AskQuestion modal.",
    ),
    (
        "session.remote-control.start",
        "interactive.command.remote-control",
        "Compare remote-control daemon CLI with in-session /remote-control toggle.",
    ),
];

pub const CAPABILITIES: Operation = Operation::new(
    "capabilities",
    "Report installed revision, commands and evidence",
    "agy --version and adapter registry",
    &[
        Implementation::native(Target::Global(|_| Ok(Output::Json(report(&installed()?)))))
            .tested_on("1.5.31", "tests/antigravity.py", "version and discovery"),
    ],
)
.bind(Contract::read("capabilities", Vec::new, Shape::Object(&[])));

fn report(version: &str) -> Value {
    let mut reference = Map::new();
    let mut commands = Map::new();
    let mut groups = Map::new();
    let mut access = Map::new();
    for &(group, entries) in GROUPS {
        groups.insert(group.into(), json!(entries.len()));
        for op in entries {
            if let Some(spec) = op.contract {
                commands.insert(spec.path.into(), json!(op.name));
            }
            let mut routes = Vec::new();
            for route in op.implementations {
                let evidence = route.tested.as_ref();
                let verified = version == TARGET
                    && cfg!(all(target_os = "macos", target_arch = "aarch64"))
                    && evidence.is_some_and(|e| e.version == version);
                let kind = if route.id == "acp" {
                    "acp_stdio"
                } else {
                    "global"
                };
                access.entry(kind).or_insert_with(|| json!({}))[op.name] = json!(verified);
                let available = match (op.name, version, route.id) {
                    ("capabilities", _, _) => Some(true),
                    (_, v, _) if v != TARGET => Some(false),
                    (_, _, "terminal-process") => Some(cfg!(target_os = "macos")),
                    ("account.usage" | "session.conversations.list", _, _) | (_, _, "acp") => None,
                    _ => Some(true),
                };
                let reason = match available {
                    None => Some("requires runtime access"),
                    Some(false) => Some("unsupported revision"),
                    _ => None,
                };
                routes.push(json!({
                    "id": route.id, "interface": route.interface, "custom": route.custom, "access": kind,
                    "requires_instance": false, "verified": verified, "available": available, "reason": reason,
                    "test": evidence.map(|e|e.test), "tested_version": evidence.map(|e|e.version),
                    "scope": evidence.map(|e|e.scope)
                }));
            }
            let route = routes.first().unwrap_or(&Value::Null);
            let available = if routes.is_empty() {
                json!(false)
            } else {
                route["available"].clone()
            };
            let mut entry = json!({
                "group": group, "source": op.source, "usage": op.usage,
                "contract": op.contract.map(|s| s.describe()),
                "command": op.contract.map(|s| s.path).or_else(|| super::parameter_command(group, op)),
                "parameter": op.parameter, "implemented": op.implemented(),
                "verified": route["verified"] == true, "available": available, "interface": route["interface"],
                "requires_instance": op.implemented().then_some(false), "implementations": routes
            });
            let invocations: Vec<Value> = INVOCATIONS
                .iter()
                .filter(|&&(canonical, _, _, _)| canonical == op.name)
                .map(|&(_, id, usage, source)| json!({"id": id, "usage": usage, "source": source}))
                .collect();
            if !invocations.is_empty() {
                entry["invocations"] = Value::Array(invocations);
            }
            reference.insert(op.name.into(), entry);
        }
    }
    let count = |key: &str| reference.values().filter(|v| v[key] == true).count();
    json!({
        "contract_version": CONTRACT_VERSION, "harness": NAME, "installed_version": version,
        "reference_version": TARGET, "version_match": version == TARGET,
        "coverage": "partial", "interface": "native CLI and ACP stdio", "counts_provisional": true,
        "unresolved_overlaps": OVERLAPS.iter().map(|(a, b, question)| json!({"operations": [a, b], "question": question})).collect::<Vec<_>>(),
        "counts": {"known": reference.len(), "commands": commands.len(),
                   "implemented": count("implemented"), "verified": count("verified")},
        "reference": reference, "commands": commands, "groups": groups,
        "verification_by_access": access, "checked_hooks": [], "hook_checks": [],
        "limits": [super::HELP, "Authenticated operations require an existing login. Native launch reports handoff only."]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn invocations_overlaps_and_provisional_counts_are_consistent() {
        let r = report(TARGET);
        assert_eq!(r["counts_provisional"], true);
        let reference = r["reference"].as_object().expect("reference map");
        assert_eq!(r["counts"]["known"], reference.len());

        let mut invocation_ids = BTreeSet::new();
        for &(canonical, id, usage, source) in INVOCATIONS {
            assert!(
                reference.contains_key(canonical),
                "missing canonical {canonical}"
            );
            assert!(invocation_ids.insert(id), "duplicate invocation {id}");
            assert!(
                !reference.contains_key(id),
                "collapsed invocation {id} must not be counted in reference"
            );
            let list = reference[canonical]["invocations"]
                .as_array()
                .expect("invocations array");
            assert!(list.contains(&json!({"id": id, "usage": usage, "source": source})));
        }

        let mut overlap_pairs = BTreeSet::new();
        for &(a, b, question) in OVERLAPS {
            assert_ne!(a, b, "self-overlap on {a}");
            assert!(!question.is_empty(), "empty overlap question for {a}/{b}");
            assert!(reference.contains_key(a), "missing overlap op {a}");
            assert!(reference.contains_key(b), "missing overlap op {b}");
            let pair = if a < b { (a, b) } else { (b, a) };
            assert!(overlap_pairs.insert(pair), "duplicate overlap pair {a}/{b}");
        }
    }

    #[test]
    fn discovery_only_groups_have_stable_sources_and_no_implementations() {
        let r = report(TARGET);
        for group in ["interactive", "config", "cli"] {
            let entries = r["reference"]
                .as_object()
                .unwrap()
                .values()
                .filter(|entry| entry["group"] == group)
                .collect::<Vec<_>>();
            assert!(!entries.is_empty());
            assert_eq!(r["groups"][group], entries.len());
            assert!(
                entries
                    .iter()
                    .all(|entry| entry["implemented"] == false && entry["verified"] == false)
            );
        }
        for (name, entry) in r["reference"].as_object().unwrap() {
            let source = entry["source"].as_str().expect("source string");
            assert!(
                !source.contains("/private/tmp") && !source.contains("/tmp/"),
                "unstable temp path in source for {name}: {source}"
            );
        }
        assert_eq!(report("0.0.0")["counts"]["verified"], 0);
    }
}
