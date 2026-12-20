use super::{Binding, Implementation, Interface, Revision, Target, contract::Effect};
use serde_json::{Value, json};

pub struct Availability {
    pub available: Option<bool>,
    pub reason: Option<&'static str>,
}

pub fn report(
    harness: &str,
    installed: &str,
    target: &str,
    interfaces: &[Interface],
    availability: impl Fn(&Binding, &Implementation) -> Availability,
) -> Value {
    let mut report = json!({
        "harness": harness,
        "installed_version": installed, "reference_version": target,
        "version_match": installed == target,
        "interfaces": {}, "commands": {}
    });

    let mut count = 0;
    let mut native = 0;
    for interface in interfaces {
        report["compatibility"][interface.name] = match interface.revision {
            Revision::Unchecked => json!({"check":"none"}),
            Revision::ExactCli(revision) => json!({"check":"cli","revision":revision}),
            Revision::Package(revision) => json!({"check":"package","revision":revision}),
        };
        for op in interface.bindings() {
            count += 1;
            native += usize::from(op.native_member.is_some());
            if let Some(contract) = op.contract {
                report["commands"][contract.path] = json!(op.name);
            }
            let binding = op.implementation;
            let mut availability = availability(op, binding);
            if !interface.revision.allows_cli(installed) {
                availability.available = Some(false);
                availability.reason = Some("unsupported CLI revision");
            }
            let observation = match op.contract.map(|c| c.effect) {
                Some(Effect::Read) if matches!(binding.target, Target::Socket(_)) => {
                    Some("snapshot")
                }
                Some(Effect::Observe) => Some("subscription"),
                _ => None,
            };
            let requires_instance =
                matches!(binding.target, Target::Session { .. } | Target::Socket(_));
            let implementation = json!({
                    "id": binding.id, "mechanism": binding.mechanism.name(), "custom": binding.custom,
                    "observation": observation,
                    "requires_instance": requires_instance,
                    "available": availability.available, "reason": availability.reason,
            });
            let namespace = interface.name;
            report["interfaces"][namespace][op.name] = json!({
                "namespace": namespace, "native_member": op.native_member,
                "source": op.source, "usage": op.usage,
                "contract": op.contract.map(|s| s.describe()), "parameter": op.parameter,
                "command": op.command(),
                "implemented": true,
                "available": availability.available,
                "requires_instance": requires_instance, "implementation": implementation
            });
        }
    }
    report["counts"] = json!({
        "commands": report["commands"].as_object().unwrap().len(),
        "implemented": count, "native": native, "derived": count - native
    });
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::contract::{Contract, Shape};

    const fn list(path: &'static str) -> Binding {
        const IMPL: Implementation = Implementation::cli(Target::Global(|_| unreachable!()));
        Binding::new("list", "List items", "fixture", &IMPL).bind(Contract::read(
            path,
            Vec::new,
            Shape::Any,
        ))
    }

    #[test]
    fn discovery_and_dispatch_apply_the_same_interface_requirement() {
        const INTERFACES: &[Interface] = &[
            Interface::new("one", Revision::ExactCli("1"), &[&[list("one list")]]),
            Interface::new("two", Revision::Unchecked, &[&[list("two list")]]),
            Interface::new("three", Revision::Package("7"), &[&[list("three list")]]),
        ];
        let result = report("test", "2", "1", INTERFACES, |_, _| Availability {
            available: Some(true),
            reason: None,
        });
        assert_eq!(
            result["compatibility"],
            json!({
                "one": {"check":"cli", "revision":"1"},
                "two": {"check":"none"},
                "three": {"check":"package", "revision":"7"}
            })
        );
        for interface in INTERFACES {
            let allowed = interface
                .revision
                .check_cli(|| Ok("2".into()), "mismatch")
                .is_ok();
            assert_eq!(allowed, interface.name != "one");
            assert_eq!(
                result["interfaces"][interface.name]["list"]["available"],
                allowed
            );
            assert!(
                interface
                    .revision
                    .check_cli(|| Ok("1".into()), "mismatch")
                    .is_ok()
            );
        }
    }

    #[test]
    fn identical_ids_are_local_to_each_interface() {
        const INTERFACES: &[Interface] = &[
            Interface::new("one", Revision::Unchecked, &[&[list("one list")]]),
            Interface::new("two", Revision::Unchecked, &[&[list("two list")]]),
        ];
        let result = report("test", "1", "1", INTERFACES, |_, _| Availability {
            available: Some(true),
            reason: None,
        });
        assert_eq!(result["counts"]["implemented"], 2);
        for interface in INTERFACES {
            assert_eq!(
                result["interfaces"][interface.name]["list"]["command"],
                format!("{} list", interface.name)
            );
        }
    }
}
