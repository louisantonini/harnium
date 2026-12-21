use super::{NAME, TARGET, installed};
use crate::core::{
    Binding, Implementation, Output, Target,
    contract::{Contract, Shape},
    discovery, scope,
};
use serde_json::{Value, json};

pub const DISCOVERY: Binding = Binding::new(
    "bindings",
    "Report installed revision, commands and availability",
    "agy --version and harness registry",
    &Implementation::discovery(Target::Global(|args| {
        let query = scope::parse(DISCOVERY.contract.expect("bindings contract"), args)?;
        let full = report(&installed()?);
        Ok(Output::Json(scope::apply(full, &query)?))
    })),
)
.bind(Contract::read("bindings", scope::args, Shape::Object(&[])));

fn report(version: &str) -> Value {
    let mut result = discovery::report(NAME, version, TARGET, super::INTERFACES, |op, route| {
        let available = match (op.name, route.id) {
            ("extensions.skill.discover", _) => None,
            (_, "hooks-json" | "agy-files" | "agy-hook-input") => None,
            (_, "terminal-process") => Some(cfg!(target_os = "macos")),
            ("account.usage" | "session.conversations.list", _) | (_, "acp") => None,
            _ => Some(true),
        };
        let reason = match available {
            None => Some("requires runtime access"),
            Some(false) => Some("unsupported platform"),
            _ => None,
        };
        discovery::Availability { available, reason }
    });
    result["limits"] = json!([
        super::HELP,
        "Authenticated bindings require an existing login. Native launch reports handoff only."
    ]);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_exposes_only_implemented_bindings_and_counts() {
        let r = report(TARGET);
        assert_eq!(r["version_match"], true);
        assert_eq!(r["harness"], "antigravity");
        assert_eq!(r["installed_version"], TARGET);
        assert_eq!(r["reference_version"], TARGET);

        let reference = r["interfaces"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|i| i.as_object().unwrap());
        let commands = r["commands"].as_object().expect("commands map");
        assert_eq!(
            r["counts"],
            json!({"commands": commands.len(), "implemented": reference.clone().count(),
                   "native": reference.clone().filter(|(_, b)| b["native_member"].is_string()).count(),
                   "derived": reference.clone().filter(|(_, b)| b["native_member"].is_null()).count()})
        );
        assert!(r.get("counts_provisional").is_none());
        assert!(r.get("hook_checks").is_none());
        assert!(r.get("checked_hooks").is_none());
        assert!(r.get("verification_by_access").is_none());
        assert!(r.get("tested_version").is_none());

        assert!(r.get("groups").is_none());
        assert_eq!(
            super::super::INTERFACES
                .iter()
                .map(|i| i.bindings().count())
                .sum::<usize>(),
            reference.clone().count()
        );

        for (name, entry) in reference {
            assert_eq!(entry["implemented"], true, "unimplemented entry {name}");
            assert!(
                entry.get("verified").is_none(),
                "stale verified field on {name}"
            );
            let route = entry["implementation"]
                .as_object()
                .expect("implementation object");
            assert!(
                route.get("tested_version").is_none(),
                "stale tested_version on {name}"
            );
            assert!(route.get("test").is_none(), "stale test on {name}");
            assert!(route.get("scope").is_none(), "stale scope on {name}");
            assert!(route.get("verified").is_none(), "stale verified on {name}");
            let source = entry["source"].as_str().expect("source string");
            assert!(
                !source.contains("/private/tmp") && !source.contains("/tmp/"),
                "unstable temp path in source for {name}: {source}"
            );
        }

        assert_eq!(
            r["interfaces"]["discovery"]["bindings"]["available"],
            true
        );
        assert_eq!(
            r["interfaces"]["discovery"]["bindings"]["namespace"],
            "discovery"
        );
        assert_eq!(
            r["interfaces"]["discovery"]["bindings"]["implementation"]["id"],
            "discovery"
        );
        assert_eq!(
            r["interfaces"]["cli"]["launch.interactive"]["available"],
            true
        );
        assert_eq!(
            r["interfaces"]["process"]["instance.terminal.list"]["available"],
            cfg!(target_os = "macos")
        );
        assert!(r["interfaces"]["acp"]["acp.session.list"]["available"].is_null());
        assert!(r["interfaces"]["hook-config"]["hooks.register.config"]["available"].is_null());
        assert!(r["interfaces"]["conversation"]["subagents.list"]["available"].is_null());
        assert!(r["interfaces"]["hooks"]["subagents.events"]["available"].is_null());
        assert!(r["interfaces"]["cli"]["account.usage"]["available"].is_null());
        assert!(r["interfaces"]["cli"]["session.conversations.list"]["available"].is_null());
    }

    #[test]
    fn incompatible_version_marks_runtime_bindings_unavailable_and_preserves_counts() {
        let matching = report(TARGET);
        let mismatch = report("0.0.0");
        assert_eq!(mismatch["version_match"], false);
        assert_eq!(mismatch["counts"], matching["counts"]);
        assert_eq!(
            mismatch["interfaces"]["discovery"]["bindings"]["available"],
            true
        );
        for (name, entry) in mismatch["interfaces"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|i| i.as_object().unwrap())
        {
            if entry["namespace"] != "discovery" {
                assert_eq!(
                    entry["available"], false,
                    "{name} must be unavailable on mismatch"
                );
            }
        }
    }

    #[test]
    fn scope_filters_interfaces_recounts_and_summarizes() {
        let contract = DISCOVERY.contract.expect("bindings contract");
        let parser = contract.parser();
        for id in ["summary", "path"] {
            let arg = parser
                .get_arguments()
                .find(|a| a.get_id() == id)
                .unwrap_or_else(|| panic!("missing bindings arg {id}"));
            assert!(
                arg.get_help().is_some_and(|h| !h.to_string().trim().is_empty()),
                "missing help text for {id}"
            );
        }

        let full = report(TARGET);
        let scoped = scope::apply(
            full.clone(),
            &scope::Query {
                summary: false,
                path: vec!["acp".into(), "turn".into()],
            },
        )
        .unwrap();
        let impl_count = scoped["counts"]["implemented"].as_u64().unwrap();
        let native = scoped["counts"]["native"].as_u64().unwrap();
        let derived = scoped["counts"]["derived"].as_u64().unwrap();
        assert_eq!(impl_count, native + derived);
        assert!(scoped["counts"]["commands"].as_u64().unwrap() >= 1);
        assert_eq!(
            scoped["compatibility"],
            json!({"acp": {"check": "cli", "revision": TARGET}})
        );
        assert!(scoped.get("limits").is_none());

        let summary = scope::apply(
            full.clone(),
            &scope::Query {
                summary: true,
                path: vec!["cli".into()],
            },
        )
        .unwrap();
        assert!(!summary["commands"].as_array().unwrap().is_empty());
        for entry in summary["commands"].as_array().unwrap() {
            assert!(entry["path"].as_str().unwrap().starts_with("cli "));
            assert!(entry.get("contract").is_none());
        }

        assert!(scope::apply(
            full,
            &scope::Query {
                summary: true,
                path: vec!["unknown".into()],
            },
        )
        .is_err());
    }
}
