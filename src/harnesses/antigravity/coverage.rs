use super::{GROUPS, NAME, TARGET, installed};
use crate::core::inventory;
use crate::core::{
    Implementation, Operation, Output, Target,
    contract::{Contract, Shape},
};
use serde_json::{Value, json};

pub const CAPABILITIES: Operation =
    Operation::new(
        "capabilities",
        "Report installed revision, commands and evidence",
        "agy --version and adapter registry",
        &Implementation::native(Target::Global(|_| Ok(Output::Json(report(&installed()?)))))
            .tested_on("1.5.31", "tests/antigravity.py", "version and discovery"),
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
