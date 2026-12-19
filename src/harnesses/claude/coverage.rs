use super::{GROUPS, NAME, TARGET, native, session};
use crate::core::{CONTRACT_VERSION, Operation, Output};
use serde_json::{Map, Value, json};

// Evidence is pinned independently of the rolling target. Changing TARGET cannot renew it.
const TESTED: &str = "2.1.332";
const CHECKED: &[&str] = &[
    "capabilities",
    "launch",
    "list",
    "inspect",
    "logs",
    "attach",
    "stop",
    "cli.auto-mode.defaults",
    "cli.plugin.list",
    "cli.plugin.marketplace.list",
];
const HOOKS: &[&str] = &["SessionStart", "UserPromptSubmit"];

pub const CAPABILITIES: Operation = Operation::new(
    "capabilities",
    "[ID]  Report version, coverage and session availability as JSON",
    "claude --version and adapter registry",
    |args| {
        let banner = native(&["--version"])?;
        let installed = banner
            .split_whitespace()
            .next()
            .ok_or("Claude returned no version")?;
        let instance = if args.is_empty() {
            None
        } else {
            Some(session::one(args, true)?)
        };
        Ok(Output::Json(report(installed, instance.as_ref())))
    },
);

fn report(installed: &str, instance: Option<&Value>) -> Value {
    let tested = installed == TESTED
        && installed == TARGET
        && cfg!(all(target_os = "macos", target_arch = "aarch64"));
    let mut operations = Map::new();
    let mut reference = Map::new();
    let mut groups = Map::new();
    for &(group, entries) in GROUPS {
        groups.insert(group.into(), json!(entries.len()));
        for op in entries {
            let implemented = op.handler.is_some();
            if implemented {
                operations.insert(op.name.into(), json!(op.usage));
            }
            let available = match (implemented, op.accepts) {
                (false, _) => Some(false),
                (true, None) => Some(true),
                (true, Some(check)) => instance.map(check),
            };
            let requires_instance = implemented.then_some(op.accepts.is_some());
            reference.insert(op.name.into(),json!({
                "group":group, "source":op.source, "usage":op.usage,
                "implemented":implemented, "verified":tested && implemented && CHECKED.contains(&op.name),
                "available":available, "requires_instance":requires_instance
            }));
        }
    }
    let verified = reference
        .values()
        .filter(|entry| entry["verified"] == true)
        .count();
    json!({
        "contract_version":CONTRACT_VERSION,"harness":NAME,"installed_version":installed,"reference_version":TARGET,
        "version_match":installed==TARGET,"coverage":"partial","interface":"native CLI",
        "counts":{"known":reference.len(),"implemented":operations.len(),"verified":verified},
        "groups":groups, "operations":operations,"reference":reference,
        "instance_id":instance.and_then(|row|row["id"].as_str()),
        "checked_hooks":if tested {HOOKS}else{&[] as &[&str]},
        "tested_platform":"macOS arm64","tested_version":TESTED,
        "limits":[
            "Sources describe the reference revision. Discovery is incomplete.",
            "Implementation counts dedicated commands. Native flags and hooks can also pass through launch.",
            "Checked hooks cover context delivery only.",
            "Availability reflects session metadata only.",
            "SDK query methods require an SDK session."
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::super::operations;
    use super::*;
    #[test]
    fn another_version_does_not_inherit_verification() {
        let r = report("other", None);
        assert_eq!(r["counts"]["verified"], 0);
        assert_eq!(r["checked_hooks"], json!([]));
        assert_eq!(r["reference"]["inspect"]["available"], Value::Null);
        assert_eq!(r["reference"]["send"]["implemented"], false);
    }

    #[test]
    fn inventory_has_unique_names_and_checked_handlers() {
        let mut names = std::collections::BTreeSet::new();
        for op in operations() {
            assert!(names.insert(op.name), "duplicate operation {}", op.name);
            assert!(!op.name.is_empty() && !op.name.contains(char::is_whitespace));
            assert!(
                !op.source.trim().is_empty() && !op.usage.trim().is_empty(),
                "{}",
                op.name
            );
        }
        let r = report(TARGET, None);
        assert_eq!(r["reference"].as_object().unwrap().len(), names.len());
        for name in CHECKED {
            assert!(r["operations"][name].is_string())
        }
        for event in HOOKS {
            assert!(names.contains(format!("hook.{event}").as_str()))
        }
    }
}
