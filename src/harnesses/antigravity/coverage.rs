use super::{GROUPS, NAME, TARGET, installed};
use crate::core::{
    CONTRACT_VERSION, Implementation, Operation, Output, Target,
    contract::{Contract, Shape},
};
use serde_json::{Map, Value, json};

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
            for route in op.implementation.iter().copied() {
                let evidence = route.tested.as_ref();
                let verified = version == TARGET
                    && cfg!(all(target_os = "macos", target_arch = "aarch64"))
                    && evidence.is_some_and(|e| e.version == version);
                let kind = match route.id {
                    "acp" => "acp_stdio",
                    "terminal-process" => "process",
                    "hooks-json" => "workspace",
                    "agy-files" => "conversation_files",
                    "agy-hook-input" => "hook_input",
                    _ => "global",
                };
                access.entry(kind).or_insert_with(|| json!({}))[op.name] = json!(verified);
                let available = match (op.name, version, route.id) {
                    ("capabilities", _, _) => Some(true),
                    (_, v, _) if v != TARGET => Some(false),
                    (_, _, "hooks-json" | "agy-files" | "agy-hook-input") => None,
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
            let entry = json!({
                "group": group, "source": op.source, "usage": op.usage,
                "contract": op.contract.map(|s| s.describe()),
                "command": op.command(),
                "parameter": op.parameter, "implemented": op.implemented(),
                "verified": route["verified"] == true, "available": available, "interface": route["interface"],
                "requires_instance": op.implemented().then_some(false), "implementations": routes
            });
            reference.insert(op.name.into(), entry);
        }
    }
    let count = |key: &str| reference.values().filter(|v| v[key] == true).count();
    json!({
        "contract_version": CONTRACT_VERSION, "harness": NAME, "installed_version": version,
        "reference_version": TARGET, "version_match": version == TARGET,
        "coverage": "partial", "interface": "native CLI and ACP stdio", "counts_provisional": true,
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

    #[test]
    fn inventory_counts_are_provisional() {
        let r = report(TARGET);
        assert_eq!(r["counts_provisional"], true);
        let reference = r["reference"].as_object().expect("reference map");
        assert_eq!(r["counts"]["known"], reference.len());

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
