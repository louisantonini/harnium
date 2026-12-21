use super::{NAME, TARGET};
use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Target, discovery, scope};
use serde_json::{Value, json};

pub const DISCOVERY: Binding = Binding::new(
    "bindings",
    "Report version, implemented bindings and session availability as JSON",
    "codex --version and harness registry",
    &Implementation::discovery(Target::Global(|args| {
        let query = scope::parse(DISCOVERY.contract.expect("bindings contract"), args)?;
        let installed = super::installed()?;
        Ok(Output::Json(scope::apply(report(&installed), &query)?))
    })),
)
.bind(Contract::read("bindings", scope::args, Shape::Object(&[])));

pub(crate) fn report(installed: &str) -> Value {
    let mut result = discovery::report(NAME, installed, TARGET, super::INTERFACES, |_, route| {
        let (eligible, reason) = match route.target {
            Target::Global(_) | Target::Library(_) => (Some(true), None),
            Target::Socket(_) => (
                None,
                Some("requires an explicit local daemon --socket PATH"),
            ),
            Target::Session { .. } => (None, Some("requires an implemented Codex runtime target")),
        };
        discovery::Availability {
            available: eligible,
            reason,
        }
    });
    let Value::Object(details) = json!({
        "limits": [
            "Discovery can list same-user processes. Live thread control requires a compatible App Server socket and a loaded thread.",
            "Launch hooks apply to the child process.",
            format!("Sources describe the reference revision (rust-v{TARGET}).")
        ]
    }) else {
        unreachable!()
    };
    result.as_object_mut().unwrap().extend(details);
    result
}

#[cfg(test)]
mod tests {
    use super::super::parse_version;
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
        assert_eq!(counts.len(), 4, "unexpected counts keys: {counts:?}");
        assert!(counts.contains_key("commands") && counts.contains_key("implemented"));
        for (op_name, entry) in r["interfaces"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|i| i.as_object().unwrap())
        {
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
    fn availability_follows_revision_and_target_requirements() {
        for version in [TARGET, "0.178.0"] {
            let r = report(version);
            assert_eq!(r["version_match"], version == TARGET);
            assert_eq!(r["harness"], "codex");
            assert_eq!(
                r["interfaces"]["discovery"]["bindings"]["implementation"]["id"],
                "discovery"
            );
            assert_no_evidence_fields(&r);
            for binding in super::super::INTERFACES.iter().flat_map(|i| i.bindings()) {
                let name = binding.name;
                let entry = &r["interfaces"][binding.namespace()][name];
                let path = binding.command().unwrap();
                assert_eq!(entry["command"], path, "{name}");
                assert_eq!(entry["parameter"], json!(binding.parameter), "{name}");
                if binding.contract.is_some() {
                    assert_eq!(r["commands"][path], name);
                }
                let needs_instance = matches!(
                    binding.implementation.target,
                    Target::Session { .. } | Target::Socket(_)
                );
                assert_eq!(entry["requires_instance"], needs_instance, "{name}");
                let expected = match binding.implementation.target {
                    Target::Global(_) => json!(true),
                    _ if version != TARGET => json!(false),
                    Target::Library(_) => json!(true),
                    _ => Value::Null,
                };
                assert_eq!(entry["available"], expected, "{name}");
            }
        }
    }

    #[test]
    fn parses_cli_version() {
        assert_eq!(parse_version("codex-cli 0.179.0\n").unwrap(), "0.179.0");
        assert_eq!(parse_version("codex 0.179.0").unwrap(), "0.179.0");
        assert_eq!(parse_version("0.179.0\n").unwrap(), "0.179.0");
        assert!(parse_version("").is_err());
        assert!(parse_version("garbage").is_err());
        assert!(parse_version("codex-cli 0.179.0 extra").is_err());
        assert!(parse_version("unexpected output string").is_err());
    }

    #[test]
    fn scope_filters_parent_command_recounts_totals_and_summarizes() {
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
                path: vec!["app-server".into(), "turn".into(), "events".into()],
            },
        )
        .unwrap();
        assert_eq!(scoped["counts"]["commands"], 2);
        assert!(scoped["commands"].get("app-server turn events").is_some());
        assert!(scoped["commands"].get("app-server turn events stream").is_some());
        assert_eq!(
            scoped["compatibility"],
            json!({"app-server": {"check": "cli", "revision": TARGET}})
        );
        assert!(scoped.get("limits").is_none());

        let summary = scope::apply(
            full.clone(),
            &scope::Query {
                summary: true,
                path: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(summary["counts"]["commands"], full["counts"]["commands"]);
        for entry in summary["commands"].as_array().unwrap() {
            assert!(entry["path"].is_string());
            assert!(entry["description"].is_string());
            assert!(entry["effect"].is_string());
            assert!(entry.get("contract").is_none());
            assert!(entry.get("inputs").is_none());
        }

        assert!(scope::apply(
            full,
            &scope::Query {
                summary: false,
                path: vec!["app-server".into(), "turn".into(), "stee".into()],
            },
        )
        .is_err());
    }
}
