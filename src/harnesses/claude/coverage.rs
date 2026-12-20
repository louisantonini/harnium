use super::{Access, GROUPS, NAME, TARGET};
use crate::core::contract::*;
use crate::core::inventory;
use crate::core::{Binding, Implementation, Output, Target};
use serde_json::{Value, json};

pub const CAPABILITIES: Binding = Binding::new(
    "capabilities",
    "Report version, bindings and session availability as JSON",
    "claude --version and adapter registry",
    &Implementation::native(Target::Global(|args| {
        let installed = super::installed()?;
        let (args, sdk) = match args {
            [rest @ .., flag, dir] if flag == "--sdk" => {
                (rest, Some(super::interfaces::sdk::available(dir)))
            }
            _ => (args, None),
        };
        let (row, path) = super::resolve(args)?;
        let socket = path.map(|path| {
            installed == TARGET
                && super::inspector::probe(path, row.as_ref().and_then(|r| r["pid"].as_u64()))
                    .is_ok()
        });
        Ok(Output::Json(report(&installed, row.as_ref(), socket, sdk)))
    })),
)
.bind(Contract::read(
    "capabilities",
    || {
        vec![
            option("instance", "ID"),
            option("socket", "PATH"),
            option("sdk", "PACKAGE_DIR"),
        ]
    },
    Shape::Object(&[]),
));

fn report(
    installed: &str,
    instance: Option<&Value>,
    socket: Option<bool>,
    sdk: Option<bool>,
) -> Value {
    let mut result = inventory::report(NAME, installed, TARGET, GROUPS, |_, route| {
        let (eligible, reason) = Access {
            row: instance,
            installed: Some(installed),
            socket,
            sdk,
        }
        .eligible(route);
        let target = match route.target {
            Target::Global(_) => "global",
            Target::Library(_) => "sdk_package",
            Target::Session { .. } => "listed_instance",
            Target::Socket(_) => "interactive_socket",
        };
        inventory::Access {
            kind: target,
            available: eligible,
            reason,
        }
    });
    let Value::Object(details) = json!({
        "instance_id": instance.and_then(|row| row["id"].as_str()),
        "limits": [
            "Sources describe the reference revision.",
            "Capability counts include independently exposed launch controls.",
            "Inspector availability confirms access and launch revision only. UI state can change.",
            "The inspector socket grants full debugger access to anyone who can connect.",
            "Interactive session discovery reads the Claude sessions registry and cannot attach to sessions started without an opt-in --inspect-socket."
        ]
    }) else {
        unreachable!()
    };
    result.as_object_mut().unwrap().extend(details);
    result
}

#[cfg(test)]
mod tests {
    use super::super::operations;
    use super::*;

    #[test]
    fn mismatched_version_marks_socket_routes_unavailable() {
        let r = report("other", None, None, None);
        assert_eq!(r["version_match"], false);
        assert_eq!(r["reference"]["inspect"]["available"], Value::Null);
        assert_eq!(r["reference"]["draft"]["available"], false);
        assert_eq!(r["reference"]["cli.print"]["available"], true);
        assert!(r["counts"].get("verified").is_none());
        assert!(r.get("checked_hooks").is_none());
        assert!(r.get("hook_checks").is_none());
        assert!(r.get("tested_version").is_none());
    }

    #[test]
    fn registry_has_unique_names_and_valid_contracts() {
        let mut names = std::collections::BTreeSet::new();
        let mut commands = std::collections::BTreeSet::new();
        for op in operations() {
            assert!(op.implemented(), "unimplemented entry {}", op.name);
            if let Some(contract) = op.contract {
                assert!(commands.insert(contract.path));
                assert!(
                    contract.path == "capabilities"
                        || ["cli ", "runtime ", "registry ", "config ", "sdk "]
                            .iter()
                            .any(|prefix| contract.path.starts_with(prefix)),
                    "command path {:?} for {} must declare an explicit interface prefix",
                    contract.path,
                    op.name
                );
                contract.parser().debug_assert();
            }
            if let Some(name) = op.parameter {
                assert_eq!(op.parent, Some("cli launch"), "{}", op.name);
                assert_eq!(op.command(), Some("cli launch"), "{}", op.name);
                assert!(
                    super::super::launch::LAUNCH
                        .contract
                        .unwrap()
                        .parser()
                        .get_arguments()
                        .any(|a| a.get_long() == Some(name))
                );
            }
            assert_eq!(
                op.implemented(),
                op.parameter.is_some() ^ op.contract.is_some()
            );
            let route = op.implementation.expect("implemented binding");
            assert!(!route.id.is_empty());
            assert!(names.insert(op.name), "duplicate operation {}", op.name);
            assert!(!op.name.is_empty() && !op.name.contains(char::is_whitespace));
            assert!(
                !op.source.trim().is_empty() && !op.usage.trim().is_empty(),
                "{}",
                op.name
            );
        }
        let r = report(TARGET, None, None, None);
        assert_eq!(r["version_match"], true);
        assert_eq!(r["reference"].as_object().unwrap().len(), names.len());
        assert_eq!(r["counts"]["commands"], commands.len());
        assert_eq!(r["counts"]["implemented"], names.len());
        assert!(
            r["reference"]
                .as_object()
                .unwrap()
                .values()
                .all(|entry| entry["implemented"] == true)
        );
    }

    #[test]
    fn registration_metadata_and_availability_are_exposed_for_key_routes() {
        let current = report(TARGET, None, None, None);

        let discover = &current["reference"]["session.discover"];
        assert_eq!(discover["command"], "registry session discover");
        assert_eq!(discover["implemented"], true);
        assert_eq!(discover["available"], true);
        assert_eq!(discover["implementation"]["id"], "sessions-registry");

        let auth = &current["reference"]["cli.auth.status"];
        assert_eq!(auth["command"], "cli auth status");
        assert_eq!(auth["implemented"], true);
        assert_eq!(auth["available"], true);
        assert_eq!(auth["implementation"]["id"], "cli");

        let agents = &current["reference"]["cli.agents"];
        assert_eq!(agents["command"], "cli agents");
        assert_eq!(agents["implemented"], true);
        assert_eq!(agents["available"], true);
        assert_eq!(agents["implementation"]["id"], "cli");

        let print_entry = &current["reference"]["cli.print"];
        assert_eq!(print_entry["command"], "cli print");
        assert_eq!(print_entry["implemented"], true);
        assert_eq!(print_entry["available"], true);
        assert_eq!(print_entry["contract"]["effect"], "submit");
        assert_eq!(print_entry["contract"]["output"]["mode"], "json");
        assert_eq!(print_entry["implementation"]["id"], "cli");

        let stream_entry = &current["reference"]["cli.print.stream"];
        assert_eq!(stream_entry["command"], "cli print stream");
        assert_eq!(stream_entry["implemented"], true);
        assert_eq!(stream_entry["available"], true);
        assert_eq!(stream_entry["contract"]["effect"], "submit");
        assert_eq!(stream_entry["contract"]["output"]["mode"], "ndjson");
        assert_eq!(stream_entry["implementation"]["id"], "cli");
    }
}
