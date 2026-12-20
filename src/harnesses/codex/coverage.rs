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
    fn availability_follows_revision_and_target_requirements() {
        for version in [TARGET, "0.178.0"] {
            let r = report(version);
            assert_eq!(r["version_match"], version == TARGET);
            assert_eq!(r["harness"], "codex");
            assert_no_evidence_fields(&r);
            for binding in super::super::operations() {
                let name = binding.name;
                let entry = &r["reference"][name];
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
            assert!(!op.implementation.id.is_empty());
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
