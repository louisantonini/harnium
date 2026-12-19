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
            reference.insert(op.name.into(), json!({
                "group": group, "source": op.source, "usage": op.usage,
                "contract": op.contract.map(|s| s.describe()),
                "command": op.contract.map(|s| s.path).or_else(|| super::parameter_command(group, op)),
                "parameter": op.parameter, "implemented": op.implemented(),
                "verified": route["verified"] == true, "available": available, "interface": route["interface"],
                "requires_instance": op.implemented().then_some(false), "implementations": routes
            }));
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
