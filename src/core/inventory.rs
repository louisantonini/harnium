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
        "version_match": installed == target, "coverage": "partial", "counts_provisional": true,
        "interfaces": {}, "groups": {}, "commands": {}, "reference": {}, "verification_by_access": {},
        "checked_hooks": [], "hook_checks": [], "tested_platform": "macOS arm64"
    });
    let mut implemented = 0;
    let mut verified = 0;
    for &(group, entries) in groups {
        let total = report["groups"][group].as_u64().unwrap_or_default() + entries.len() as u64;
        report["groups"][group] = json!(total);
        for op in entries {
            if let Some(contract) = op.contract {
                report["commands"][contract.path] = json!(op.name);
            }
            let implementation = op.implementation.map(|binding| {
                implemented += 1;
                let evidence = binding.tested.as_ref();
                let checked = installed == target
                    && evidence.is_some_and(|e| e.version == installed)
                    && cfg!(all(target_os = "macos", target_arch = "aarch64"));
                verified += usize::from(checked);
                let access = access(op, binding);
                report["verification_by_access"][access.kind][op.name] = json!(checked);
                let observation = match op.contract.map(|c| c.effect) {
                    Some(Effect::Read) if matches!(binding.target, Target::Socket(_)) => Some("snapshot"),
                    Some(Effect::Observe) => Some("subscription"),
                    _ => None,
                };
                json!({
                    "id": binding.id, "interface": binding.interface, "custom": binding.custom,
                    "access": access.kind, "observation": observation,
                    "requires_instance": matches!(binding.target, Target::Session { .. } | Target::Socket(_)),
                    "tested_version": evidence.map(|e| e.version),
                    "test": evidence.map(|e| e.test), "scope": evidence.map(|e| e.scope),
                    "verified": checked, "available": access.available, "reason": access.reason,
                })
            }).unwrap_or(Value::Null);
            let namespace = op.namespace();
            report["interfaces"][namespace][op.name] = json!(op.command());
            report["reference"][op.name] = json!({
                "namespace": namespace,
                "group": group, "source": op.source, "usage": op.usage,
                "contract": op.contract.map(|s| s.describe()), "parameter": op.parameter,
                "command": op.command(), "interface": implementation["interface"],
                "implemented": op.implemented(), "verified": implementation["verified"] == true,
                "available": if op.implemented() { implementation["available"].clone() } else { json!(false) },
                "requires_instance": implementation["requires_instance"], "implementation": implementation
            });
        }
    }
    report["counts"] = json!({
        "known": report["reference"].as_object().unwrap().len(),
        "commands": report["commands"].as_object().unwrap().len(),
        "implemented": implemented, "verified": verified
    });
    report
}
