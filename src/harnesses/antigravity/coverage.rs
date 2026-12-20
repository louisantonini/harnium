use super::{GROUPS, NAME, TARGET, installed};
use crate::core::inventory;
use crate::core::{
    Binding, Implementation, Output, Target,
    contract::{Contract, Shape},
};
use serde_json::{Value, json};

pub const CAPABILITIES: Binding = Binding::new(
    "capabilities",
    "Report installed revision, commands and availability",
    "agy --version and adapter registry",
    &Implementation::native(Target::Global(|_| Ok(Output::Json(report(&installed()?))))),
)
.bind(Contract::read("capabilities", Vec::new, Shape::Object(&[])));

fn report(version: &str) -> Value {
    let mut result = inventory::report(NAME, version, TARGET, GROUPS, |op, route| {
        let kind = match route.id {
            "acp" => "acp_stdio",
            "terminal-process" => "process",
            "hooks-json" => "workspace",
            "agy-files" => "conversation_files",
            "agy-hook-input" => "hook_input",
            _ => "global",
        };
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
        inventory::Access {
            kind,
            available,
            reason,
        }
    });
    result["limits"] = json!([
        super::HELP,
        "Authenticated operations require an existing login. Native launch reports handoff only."
    ]);
    result
}

#[cfg(test)]
mod tests {
    use super::super::operations;
    use super::*;

    #[test]
    fn report_exposes_only_implemented_bindings_and_counts() {
        let r = report(TARGET);
        assert_eq!(r["version_match"], true);
        assert_eq!(r["harness"], "antigravity");
        assert_eq!(r["installed_version"], TARGET);
        assert_eq!(r["reference_version"], TARGET);

        let reference = r["reference"].as_object().expect("reference map");
        let commands = r["commands"].as_object().expect("commands map");
        assert_eq!(r["counts"], json!({"commands": commands.len(), "implemented": reference.len()}));
        assert!(r.get("counts_provisional").is_none());
        assert!(r.get("hook_checks").is_none());
        assert!(r.get("checked_hooks").is_none());
        assert!(r.get("verification_by_access").is_none());
        assert!(r.get("tested_version").is_none());

        for group in ["interactive", "config", "cli"] {
            assert!(r["groups"].get(group).is_none(), "unexpected empty/discovery group {group}");
        }
        assert_eq!(operations().count(), reference.len());

        for (name, entry) in reference {
            assert_eq!(entry["implemented"], true, "unimplemented entry {name}");
            assert!(entry.get("verified").is_none(), "stale verified field on {name}");
            let route = entry["implementation"].as_object().expect("implementation object");
            assert!(route.get("tested_version").is_none(), "stale tested_version on {name}");
            assert!(route.get("test").is_none(), "stale test on {name}");
            assert!(route.get("scope").is_none(), "stale scope on {name}");
            assert!(route.get("verified").is_none(), "stale verified on {name}");
            let source = entry["source"].as_str().expect("source string");
            assert!(
                !source.contains("/private/tmp") && !source.contains("/tmp/"),
                "unstable temp path in source for {name}: {source}"
            );
        }

        assert_eq!(r["reference"]["capabilities"]["available"], true);
        assert_eq!(r["reference"]["launch.interactive"]["available"], true);
        assert_eq!(
            r["reference"]["instance.terminal.list"]["available"],
            cfg!(target_os = "macos")
        );
        assert!(r["reference"]["acp.session.list"]["available"].is_null());
        assert!(r["reference"]["hooks.register.config"]["available"].is_null());
        assert!(r["reference"]["subagents.list"]["available"].is_null());
        assert!(r["reference"]["subagents.events"]["available"].is_null());
        assert!(r["reference"]["account.usage"]["available"].is_null());
        assert!(r["reference"]["session.conversations.list"]["available"].is_null());
    }

    #[test]
    fn incompatible_version_marks_runtime_bindings_unavailable_and_preserves_counts() {
        let matching = report(TARGET);
        let mismatch = report("0.0.0");
        assert_eq!(mismatch["version_match"], false);
        assert_eq!(mismatch["counts"], matching["counts"]);
        assert_eq!(mismatch["reference"]["capabilities"]["available"], true);
        for (name, entry) in mismatch["reference"].as_object().unwrap() {
            if name != "capabilities" {
                assert_eq!(entry["available"], false, "{name} must be unavailable on mismatch");
            }
        }
    }
}
