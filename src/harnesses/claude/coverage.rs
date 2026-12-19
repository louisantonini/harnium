use super::{GROUPS, NAME, TARGET, native, session};
use crate::core::{CONTRACT_VERSION, Implementation, Operation, Output, Target};
use serde_json::{Map, Value, json};

// Evidence is pinned independently of the rolling target. Changing TARGET cannot renew it.
const TESTED: &str = "2.1.332";
const OVERLAPS: &[(&str, &str, &str)] = &[
    (
        "turn.interrupt",
        "interactive.key.app.interrupt",
        "Does the key interrupt only the current turn?",
    ),
    (
        "task.background",
        "interactive.key.task.background",
        "Compare eligible tasks and the number affected.",
    ),
    (
        "session.rename",
        "interactive.command.rename",
        "Compare persisted title and live session effects.",
    ),
    (
        "cli.update",
        "interactive.command.restart",
        "Check whether /update installs a release or aliases /restart.",
    ),
];
const HOOKS: &[&str] = &["SessionStart", "UserPromptSubmit"];

pub const CAPABILITIES: Operation = Operation::new(
    "capabilities",
    "[ID]  Report version, coverage and session availability as JSON",
    "claude --version and adapter registry",
    &[Implementation::native(Target::Global(|args| {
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
    }))
    .tested_on("2.1.332")],
);

fn describe(op: &Operation, group: &str, installed: &str, instance: Option<&Value>) -> Value {
    let mut available = Some(false);
    let mut verified = false;
    let mut routes = Vec::new();
    for route in op.implementations {
        let eligible = match route.target {
            Target::Socket(_) => (installed != TARGET).then_some(false),
            Target::Global(_) => Some(true),
            Target::Session { accepts, .. } => instance.map(accepts),
        };
        if available != Some(true) && eligible != Some(false) {
            available = eligible;
        }
        let checked = installed == TARGET
            && route.tested == Some(installed)
            && cfg!(all(target_os = "macos", target_arch = "aarch64"));
        verified |= checked;
        routes.push(
            json!({"id":route.id,"interface":route.interface,"custom":route.custom,
        "tested_version":route.tested,"verified":checked,"available":eligible,
        "requires_instance":!matches!(route.target,Target::Global(_))}),
        );
    }
    let interface = match routes.as_slice() {
        [one] => one["interface"].clone(),
        _ => Value::Null,
    };
    let requires_instance = op
        .implemented()
        .then(|| routes.iter().all(|r| r["requires_instance"] == true));
    json!({"group":group,"source":op.source,"usage":op.usage,"interface":interface,
    "implemented":op.implemented(),"verified":verified,"available":available,
    "requires_instance":requires_instance,"implementations":routes})
}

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
            let implemented = op.implemented();
            if implemented {
                operations.insert(op.name.into(), json!(op.usage));
            }
            reference.insert(op.name.into(), describe(op, group, installed, instance));
        }
    }
    let verified = reference
        .values()
        .filter(|entry| entry["verified"] == true)
        .count();
    json!({
        "contract_version":CONTRACT_VERSION,"harness":NAME,"installed_version":installed,"reference_version":TARGET,
        "version_match":installed==TARGET,"coverage":"partial","interface":"native CLI with opt-in live inspection",
        "counts_provisional":true,
        "unresolved_overlaps":OVERLAPS.iter().map(|(a,b,question)|json!({"operations":[a,b],"question":question})).collect::<Vec<_>>(),
        "counts":{"known":reference.len(),"implemented":operations.len(),"verified":verified},
        "groups":groups, "operations":operations,"reference":reference,
        "instance_id":instance.and_then(|row|row["id"].as_str()),
        "checked_hooks":if tested {HOOKS}else{&[] as &[&str]},
        "tested_platform":"macOS arm64","tested_version":TESTED,
        "limits":[
            "Sources describe the reference revision. Discovery is incomplete.",
            "Implementation counts dedicated commands. Native flags and hooks can also pass through launch.",
            "Checked hooks cover context delivery only.",
            "Availability reflects session metadata only. Inspector operations require a separate socket target.",
            "The inspector socket grants full debugger access to anyone who can connect.",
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
        assert_eq!(r["reference"]["draft"]["available"], false);
    }

    #[test]
    fn inventory_has_unique_names_and_checked_handlers() {
        let mut names = std::collections::BTreeSet::new();
        for op in operations() {
            let mut ids = std::collections::BTreeSet::new();
            for route in op.implementations {
                assert!(ids.insert(route.id));
            }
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
        for (a, b, _) in OVERLAPS {
            assert!(names.contains(a) && names.contains(b));
        }
        for event in HOOKS {
            assert!(names.contains(format!("hook.{event}").as_str()))
        }
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;
    const DUAL: Operation = Operation::new(
        "example",
        "test",
        "fixture",
        &[
            Implementation {
                id: "custom",
                interface: "fixture",
                custom: true,
                target: Target::Global(|_| panic!("unexpected retry")),
                tested: None,
            },
            Implementation::native(Target::Global(|_| Err("provider failed".into())))
                .tested_on("2.1.332"),
        ],
    );

    #[test]
    fn prefer_eligible_provider_and_never_repeat_a_failed_call() {
        assert_eq!(DUAL.select(|_| Ok(true)).unwrap().id, "cli");
        assert_eq!(DUAL.select(|r| Ok(r.custom)).unwrap().id, "custom");
        assert!(DUAL.select(|_| Ok(false)).is_err());
        assert!(
            DUAL.select(|r| if r.custom {
                Ok(true)
            } else {
                Err("unknown".into())
            })
            .is_err()
        );
        let err = super::super::dispatch(&DUAL, &[]).err().unwrap();
        assert_eq!(err.to_string(), "provider failed");
    }

    #[test]
    fn one_operation_has_independent_evidence() {
        let entry = describe(&DUAL, "fixture", TARGET, None);
        assert!(entry["interface"].is_null());
        assert_eq!(entry["implementations"].as_array().unwrap().len(), 2);
        assert_eq!(entry["implementations"][0]["verified"], false);
        assert_eq!(entry["implementations"][1]["verified"], entry["verified"]);
        assert_eq!(entry["available"], true);
    }
}
