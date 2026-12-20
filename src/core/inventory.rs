use super::{Binding, CONTRACT_VERSION, Implementation, Target, contract::Effect};
use serde_json::{Value, json};

pub struct Access {
    pub kind: &'static str,
    pub available: Option<bool>,
    pub reason: Option<&'static str>,
}

pub fn report(
    harness: &str,
    installed: &str,
    target: &str,
    groups: &[(&str, &[Binding])],
    access: impl Fn(&Binding, &Implementation) -> Access,
) -> Value {
    let mut report = json!({
        "contract_version": CONTRACT_VERSION, "harness": harness,
        "installed_version": installed, "reference_version": target,
        "version_match": installed == target,
        "interfaces": {}, "groups": {}, "commands": {}, "reference": {}
    });
    let mut implemented = 0;

    for &(group, entries) in groups {
        if entries.is_empty() {
            continue;
        }
        let total = report["groups"][group].as_u64().unwrap_or_default() + entries.len() as u64;
        report["groups"][group] = json!(total);
        for op in entries {
            if let Some(contract) = op.contract {
                report["commands"][contract.path] = json!(op.name);
            }
            let implementation = op.implementation.map(|binding| {
                implemented += 1;
                let access = access(op, binding);
                let observation = match op.contract.map(|c| c.effect) {
                    Some(Effect::Read) if matches!(binding.target, Target::Socket(_)) => Some("snapshot"),
                    Some(Effect::Observe) => Some("subscription"),
                    _ => None,
                };
                json!({
                    "id": binding.id, "interface": binding.interface, "custom": binding.custom,
                    "access": access.kind, "observation": observation,
                    "requires_instance": matches!(binding.target, Target::Session { .. } | Target::Socket(_)),
                    "available": access.available, "reason": access.reason,
                })
            }).unwrap_or(Value::Null);
            let namespace = op.namespace();
            report["interfaces"][namespace][op.name] = json!(op.command());
            report["reference"][op.name] = json!({
                "namespace": namespace,
                "group": group, "source": op.source, "usage": op.usage,
                "contract": op.contract.map(|s| s.describe()), "parameter": op.parameter,
                "command": op.command(), "interface": implementation["interface"],
                "implemented": op.implemented(),
                "available": if op.implemented() { implementation["available"].clone() } else { json!(false) },
                "requires_instance": implementation["requires_instance"], "implementation": implementation
            });
        }
    }
    report["counts"] = json!({
        
        "commands": report["commands"].as_object().unwrap().len(),
        "implemented": implemented
    });
    report
}
