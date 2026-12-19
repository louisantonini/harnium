use super::{Access, GROUPS, NAME, TARGET};
use crate::core::contract::*;
use crate::core::{CONTRACT_VERSION, Implementation, Operation, Output, Target};
use serde_json::{Map, Value, json};

// Evidence is pinned independently of the rolling target. Changing TARGET cannot renew it.
const TESTED: &str = "2.1.332";
const OVERLAPS: &[(&str, &str, &str)] = &[
    (
        "usage",
        "interactive.command.usage",
        "Compare /usage session totals and plan limits with SDK Query.usage.",
    ),
    (
        "interactive.key.app.redraw",
        "interactive.key.chat.clear-screen",
        "Verify whether Global app:redraw shares stdout.forceRedraw() semantics with Chat chat:clearScreen beyond context guards.",
    ),
];
const HOOKS: &[(&str, &str, &str)] = &[
    (
        "SessionStart",
        "additional context reached model input",
        "tests/claude.py",
    ),
    (
        "SessionStart",
        "observe startup, resume and fork continuation with exact session identity, deliver additionalContext to model input and fail closed on missing resume session",
        "tests/claude_session_start_resume.py",
    ),
    (
        "UserPromptSubmit",
        "additional context reached model input",
        "tests/claude.py",
    ),
    (
        "UserPromptSubmit",
        "allow and block a submitted prompt before model request",
        "tests/interception.py",
    ),
    (
        "PreToolUse",
        "allow, deny and revise Write input before execution",
        "tests/interception.py",
    ),
    (
        "PermissionRequest",
        "allow, deny with message and revise Write input via updatedInput for pending tool requests",
        "tests/claude_permission_request.py",
    ),
    (
        "PostToolUse",
        "observe Write completion and deliver additionalContext and block feedback to model input",
        "tests/lifecycle.py",
    ),
    (
        "PostToolUseFailure",
        "observe Read failure, deliver additionalContext to model input and distinguish failure from PreToolUse refusal",
        "tests/claude_tool_failure.py",
    ),
    (
        "Stop",
        "allow stop and continue a turn with block feedback or additionalContext",
        "tests/lifecycle.py",
    ),
    (
        "SubagentStart",
        "observe Agent subagent start and deliver additionalContext to subagent model input",
        "tests/claude_subagent_hooks.py",
    ),
    (
        "SubagentStop",
        "allow Agent subagent stop and continue a subagent turn with block feedback or additionalContext",
        "tests/claude_subagent_hooks.py",
    ),
    (
        "InstructionsLoaded",
        "observe User, Project, Local, include, nested and path-scoped instruction loads and distinguish them from system prompt edits",
        "tests/claude_instructions_loaded.py",
    ),
    (
        "PreCompact",
        "veto or allow manual /compact with trigger, custom_instructions and compaction side-effect verification",
        "tests/claude_pre_compact.py",
    ),
    (
        "SessionEnd",
        "observe print and interactive session termination with exact session identity, reason (other, clear, prompt_input_exit), non-blocking exit and SessionEnd timeout limits",
        "tests/claude_session_end.py",
    ),
];

pub const CAPABILITIES: Operation = Operation::new(
    "capabilities",
    "Report version, coverage and session availability as JSON",
    "claude --version and adapter registry",
    &[Implementation::native(Target::Global(|args| {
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
    }))
    .tested_on("2.1.332", "tests/claude.py", "native CLI")],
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

fn describe(
    op: &Operation,
    group: &str,
    installed: &str,
    instance: Option<&Value>,
    socket: Option<bool>,
    sdk: Option<bool>,
) -> Value {
    let mut available = Some(false);
    let mut verified = false;
    let mut routes = Vec::new();
    for route in op.implementations {
        let (eligible, reason) = Access {
            row: instance,
            installed: Some(installed),
            socket,
            sdk,
        }
        .eligible(route);
        let evidence = route.tested.as_ref();
        if available != Some(true) && eligible != Some(false) {
            available = eligible;
        }
        let checked = installed == TARGET
            && evidence.is_some_and(|e| e.version == installed)
            && cfg!(all(target_os = "macos", target_arch = "aarch64"));
        verified |= checked;
        let target = match route.target {
            Target::Global(_) => "global",
            Target::Library(_) => "sdk_package",
            Target::Session { .. } => "listed_instance",
            Target::Socket(_) => "interactive_socket",
        };
        routes.push(json!({
            "id":route.id, "interface":route.interface, "custom":route.custom,
            "access":target, "observation":match op.contract.map(|c|c.effect){Some(Effect::Read) if matches!(route.target,Target::Socket(_))=>Some("snapshot"),Some(Effect::Observe)=>Some("subscription"),_=>None},
            "requires_instance":matches!(route.target,Target::Session{..}|Target::Socket(_)),
            "tested_version":evidence.map(|e|e.version),
            "test":evidence.map(|e|e.test), "scope":evidence.map(|e|e.scope),
            "verified":checked, "available":eligible, "reason":reason,
        }));
    }
    let interface = match routes.as_slice() {
        [one] => one["interface"].clone(),
        _ => Value::Null,
    };
    let requires_instance = op
        .implemented()
        .then(|| routes.iter().all(|r| r["requires_instance"] == true));
    let mut entry = json!({
        "group":group, "source":op.source, "usage":op.usage,
        "contract":op.contract.map(|s|s.describe()), "parameter":op.parameter,
        "command":op.contract.map(|s|s.path).or(op.parameter.map(|_|"launch")),
        "interface":interface, "implemented":op.implemented(),
        "verified":verified, "available":available,
        "requires_instance":requires_instance, "implementations":routes
    });
    let invocations: Vec<Value> = super::capabilities::interactive::INVOCATIONS
        .iter()
        .filter(|&&(canonical, _, _, _)| canonical == op.name)
        .map(|&(_, id, usage, source)| json!({"id": id, "usage": usage, "source": source}))
        .collect();
    if !invocations.is_empty() {
        entry["invocations"] = Value::Array(invocations);
    }
    entry
}

fn report(
    installed: &str,
    instance: Option<&Value>,
    socket: Option<bool>,
    sdk: Option<bool>,
) -> Value {
    let tested = installed == TESTED
        && installed == TARGET
        && cfg!(all(target_os = "macos", target_arch = "aarch64"));
    let mut operations = Map::new();
    let mut reference = Map::new();
    let mut groups = Map::new();
    for &(group, entries) in GROUPS {
        let total = groups
            .get(group)
            .and_then(Value::as_u64)
            .unwrap_or_default()
            + entries.len() as u64;
        groups.insert(group.into(), json!(total));
        for op in entries {
            if let Some(contract) = op.contract {
                operations.insert(contract.path.into(), json!(op.name));
            }
            reference.insert(
                op.name.into(),
                describe(op, group, installed, instance, socket, sdk),
            );
        }
    }
    let mut access = Map::new();
    for (name, entry) in &reference {
        for route in entry["implementations"].as_array().unwrap() {
            let key = route["access"].as_str().unwrap();
            let status = access.entry(key).or_insert_with(|| json!({}));
            if route["verified"] == true || status.get(name).is_none() {
                status[name] = route["verified"].clone();
            }
        }
    }
    let verified = reference
        .values()
        .filter(|entry| entry["verified"] == true)
        .count();
    let mut checked_hooks = Vec::new();
    if tested {
        for &(event, _, _) in HOOKS {
            if !checked_hooks.contains(&event) {
                checked_hooks.push(event);
            }
        }
    }
    json!({
        "contract_version":CONTRACT_VERSION,"harness":NAME,"installed_version":installed,"reference_version":TARGET,
        "version_match":installed==TARGET,"coverage":"partial","interface":"native CLI, optional Agent SDK and opt-in Bun inspection",
        "counts_provisional":true,
        "unresolved_overlaps":OVERLAPS.iter().map(|(a,b,question)|json!({"operations":[a,b],"question":question})).collect::<Vec<_>>(),
        "counts":{"known":reference.len(),"commands":operations.len(),"implemented":reference.values().filter(|v|v["implemented"]==true).count(),"verified":verified},
        "verification_by_access":access, "groups":groups, "commands":operations,"reference":reference,
        "instance_id":instance.and_then(|row|row["id"].as_str()),
        "checked_hooks":checked_hooks,
        "hook_checks":HOOKS.iter().map(|(name,scope,test)|json!({
            "event":name,"scope":scope,"test":test,"verified":tested,"command":"launch","implementation":"cli"
        })).collect::<Vec<_>>(),
        "tested_platform":"macOS arm64","tested_version":TESTED,
        "limits":[
            "Verification is scoped to the exercised implementation and fixture. Access summaries cover implemented routes only.",
            "Sources describe the reference revision. Discovery is incomplete.",
            "Capability counts include independently exposed launch controls. Native passthrough alone earns no coverage.",
            "Hook checks verify specific responses through launch. Other event responses remain unverified.",
            "Inspector availability confirms access and launch revision only. UI state can change.",
            "The inspector socket grants full debugger access to anyone who can connect.",
            "Interactive session discovery reads the Claude sessions registry and cannot attach to sessions started without an opt-in --inspect-socket.",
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
        let r = report("other", None, None, None);
        assert_eq!(r["counts"]["verified"], 0);
        assert_eq!(r["checked_hooks"], json!([]));
        assert_eq!(r["reference"]["inspect"]["available"], Value::Null);
        assert_eq!(r["reference"]["send"]["implemented"], false);
        assert_eq!(r["reference"]["draft"]["available"], false);
    }

    #[test]
    fn inventory_has_unique_names_and_checked_handlers() {
        let mut names = std::collections::BTreeSet::new();
        let mut commands = std::collections::BTreeSet::new();
        for op in operations() {
            if let Some(contract) = op.contract {
                assert!(commands.insert(contract.path));
                contract.parser().debug_assert();
            }
            if let Some(name) = op.parameter {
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
            let mut ids = std::collections::BTreeSet::new();
            for route in op.implementations {
                assert!(ids.insert(route.id));
                if let Some(e) = &route.tested {
                    assert!(!e.scope.is_empty());
                    assert!(
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join(e.test)
                            .is_file(),
                        "{}",
                        e.test
                    );
                }
            }
            assert!(names.insert(op.name), "duplicate operation {}", op.name);
            assert!(!op.name.is_empty() && !op.name.contains(char::is_whitespace));
            assert!(
                !op.source.trim().is_empty() && !op.usage.trim().is_empty(),
                "{}",
                op.name
            );
        }
        let r = report(TARGET, None, None, None);
        assert_eq!(r["reference"].as_object().unwrap().len(), names.len());
        for (a, b, _) in OVERLAPS {
            assert!(names.contains(a) && names.contains(b));
        }
        for (event, _, test) in HOOKS {
            assert!(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(test)
                    .is_file()
            );
            assert!(names.contains(format!("hook.{event}").as_str()))
        }
        let checked = r["checked_hooks"].as_array().unwrap();
        let unique_checked: std::collections::BTreeSet<_> =
            checked.iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(checked.len(), unique_checked.len());
        assert_eq!(r["hook_checks"].as_array().unwrap().len(), HOOKS.len());
    }

    #[test]
    fn subagent_hook_checks_are_scoped_and_version_gated() {
        let current = report(TARGET, None, None, None);
        let expected_verified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        let checks = current["hook_checks"].as_array().unwrap();
        for event in ["SubagentStart", "SubagentStop"] {
            let entry = checks
                .iter()
                .find(|item| item["event"] == event)
                .expect("subagent hook check present");
            assert_eq!(entry["test"], "tests/claude_subagent_hooks.py");
            assert_eq!(entry["command"], "launch");
            assert_eq!(entry["implementation"], "cli");
            assert_eq!(entry["verified"], expected_verified);
        }

        let other = report("other", None, None, None);
        for event in ["SubagentStart", "SubagentStop"] {
            let entry = other["hook_checks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["event"] == event)
                .expect("subagent hook check present");
            assert_eq!(entry["verified"], false);
        }
    }

    #[test]
    fn post_tool_use_failure_hook_check_is_scoped_and_version_gated() {
        let current = report(TARGET, None, None, None);
        let expected_verified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        let entry = current["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["event"] == "PostToolUseFailure")
            .expect("PostToolUseFailure hook check present");
        assert_eq!(entry["test"], "tests/claude_tool_failure.py");
        assert_eq!(entry["command"], "launch");
        assert_eq!(entry["implementation"], "cli");
        assert_eq!(entry["verified"], expected_verified);
        assert_eq!(
            current["checked_hooks"]
                .as_array()
                .unwrap()
                .contains(&json!("PostToolUseFailure")),
            expected_verified
        );

        let other = report("other", None, None, None);
        let entry = other["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["event"] == "PostToolUseFailure")
            .expect("PostToolUseFailure hook check present");
        assert_eq!(entry["verified"], false);
    }

    #[test]
    fn session_end_hook_check_is_scoped_and_version_gated() {
        let current = report(TARGET, None, None, None);
        let expected_verified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        let entry = current["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["event"] == "SessionEnd")
            .expect("SessionEnd hook check present");
        assert_eq!(entry["test"], "tests/claude_session_end.py");
        assert_eq!(entry["command"], "launch");
        assert_eq!(entry["implementation"], "cli");
        assert_eq!(entry["verified"], expected_verified);
        assert_eq!(
            current["checked_hooks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "SessionEnd"),
            expected_verified
        );

        let other = report("other", None, None, None);
        let other_entry = other["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["event"] == "SessionEnd")
            .expect("SessionEnd hook check present");
        assert_eq!(other_entry["verified"], false);
        assert!(
            !other["checked_hooks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "SessionEnd")
        );
    }

    #[test]
    fn instructions_loaded_hook_check_is_scoped_and_version_gated() {
        let current = report(TARGET, None, None, None);
        let expected_verified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        let entry = current["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["event"] == "InstructionsLoaded")
            .expect("InstructionsLoaded hook check present");
        assert_eq!(entry["test"], "tests/claude_instructions_loaded.py");
        assert_eq!(entry["command"], "launch");
        assert_eq!(entry["implementation"], "cli");
        assert_eq!(entry["verified"], expected_verified);
        assert_eq!(
            current["checked_hooks"]
                .as_array()
                .unwrap()
                .contains(&json!("InstructionsLoaded")),
            expected_verified
        );

        let other = report("other", None, None, None);
        let other_entry = other["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["event"] == "InstructionsLoaded")
            .expect("InstructionsLoaded hook check present");
        assert_eq!(other_entry["verified"], false);
        assert!(
            !other["checked_hooks"]
                .as_array()
                .unwrap()
                .contains(&json!("InstructionsLoaded"))
        );
    }

    #[test]
    fn session_start_resume_hook_check_is_scoped_and_version_gated() {
        let current = report(TARGET, None, None, None);
        let expected_verified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        let entry = current["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| {
                item["event"] == "SessionStart"
                    && item["test"] == "tests/claude_session_start_resume.py"
            })
            .expect("SessionStart resume hook check present");
        assert_eq!(entry["command"], "launch");
        assert_eq!(entry["implementation"], "cli");
        assert_eq!(entry["verified"], expected_verified);
        assert_eq!(
            current["checked_hooks"]
                .as_array()
                .unwrap()
                .contains(&json!("SessionStart")),
            expected_verified
        );

        let other = report("other", None, None, None);
        let other_entry = other["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| {
                item["event"] == "SessionStart"
                    && item["test"] == "tests/claude_session_start_resume.py"
            })
            .expect("SessionStart resume hook check present");
        assert_eq!(other_entry["verified"], false);
        assert!(
            !other["checked_hooks"]
                .as_array()
                .unwrap()
                .contains(&json!("SessionStart"))
        );
    }

    #[test]
    fn permission_request_hook_check_is_scoped_and_version_gated() {
        let current = report(TARGET, None, None, None);
        let expected_verified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        let entry = current["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["event"] == "PermissionRequest")
            .expect("PermissionRequest hook check present");
        assert_eq!(entry["test"], "tests/claude_permission_request.py");
        assert_eq!(entry["command"], "launch");
        assert_eq!(entry["implementation"], "cli");
        assert_eq!(entry["verified"], expected_verified);
        assert_eq!(
            current["checked_hooks"]
                .as_array()
                .unwrap()
                .contains(&json!("PermissionRequest")),
            expected_verified
        );

        let other = report("other", None, None, None);
        let other_entry = other["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["event"] == "PermissionRequest")
            .expect("PermissionRequest hook check present");
        assert_eq!(other_entry["verified"], false);
        assert!(
            !other["checked_hooks"]
                .as_array()
                .unwrap()
                .contains(&json!("PermissionRequest"))
        );
    }

    #[test]
    fn pre_compact_hook_check_is_scoped_and_version_gated() {
        let current = report(TARGET, None, None, None);
        let expected_verified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        let entry = current["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["event"] == "PreCompact")
            .expect("PreCompact hook check present");
        assert_eq!(entry["test"], "tests/claude_pre_compact.py");
        assert_eq!(entry["command"], "launch");
        assert_eq!(entry["implementation"], "cli");
        assert_eq!(entry["verified"], expected_verified);
        assert_eq!(
            current["checked_hooks"]
                .as_array()
                .unwrap()
                .contains(&json!("PreCompact")),
            expected_verified
        );

        let other = report("other", None, None, None);
        let other_entry = other["hook_checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["event"] == "PreCompact")
            .expect("PreCompact hook check present");
        assert_eq!(other_entry["verified"], false);
        assert!(
            !other["checked_hooks"]
                .as_array()
                .unwrap()
                .contains(&json!("PreCompact"))
        );
    }

    #[test]
    fn session_discover_is_scoped_and_version_gated() {
        let current = report(TARGET, None, None, None);
        let expected_verified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        let entry = &current["reference"]["session.discover"];
        assert_eq!(entry["command"], "session discover");
        assert_eq!(entry["implemented"], true);
        assert_eq!(entry["available"], true);
        assert_eq!(entry["verified"], expected_verified);
        assert_eq!(entry["implementations"][0]["id"], "sessions-registry");
        assert_eq!(
            entry["implementations"][0]["test"],
            "tests/claude_discover.py"
        );

        let other = report("other", None, None, None);
        assert_eq!(other["reference"]["session.discover"]["verified"], false);
    }

    #[test]
    fn cli_auth_status_is_scoped_and_version_gated() {
        let current = report(TARGET, None, None, None);
        let expected_verified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        let entry = &current["reference"]["cli.auth.status"];
        assert_eq!(entry["command"], "auth status");
        assert_eq!(entry["implemented"], true);
        assert_eq!(entry["available"], true);
        assert_eq!(entry["verified"], expected_verified);
        assert_eq!(entry["implementations"][0]["id"], "cli");
        assert_eq!(entry["implementations"][0]["test"], "tests/claude_auth.py");
        assert_eq!(
            entry["implementations"][0]["scope"],
            "logged-out isolated fake home"
        );

        let other = report("other", None, None, None);
        assert_eq!(other["reference"]["cli.auth.status"]["verified"], false);
    }

    #[test]
    fn cli_agents_verification_tracks_installed_revision() {
        let current = report(TARGET, None, None, None);
        let entry = &current["reference"]["cli.agents"];
        assert_eq!(entry["command"], "agents");
        assert_eq!(entry["implemented"], true);
        assert_eq!(entry["available"], true);
        assert_eq!(
            entry["verified"],
            cfg!(all(target_os = "macos", target_arch = "aarch64"))
        );
        assert_eq!(entry["implementations"][0]["id"], "cli");
        assert_eq!(
            entry["implementations"][0]["test"],
            "tests/claude_agents.py"
        );

        let other = report("other", None, None, None);
        assert_eq!(other["reference"]["cli.agents"]["verified"], false);
    }

    #[test]
    fn cli_print_and_stream_verification_tracks_installed_revision() {
        let current = report(TARGET, None, None, None);

        let print_entry = &current["reference"]["cli.print"];
        assert_eq!(print_entry["command"], "print");
        assert_eq!(print_entry["implemented"], true);
        assert_eq!(print_entry["available"], true);
        assert_eq!(
            print_entry["verified"],
            cfg!(all(target_os = "macos", target_arch = "aarch64"))
        );
        assert_eq!(print_entry["contract"]["effect"], "submit");
        assert_eq!(print_entry["contract"]["output"]["mode"], "json");
        assert_eq!(print_entry["implementations"][0]["id"], "cli");

        let stream_entry = &current["reference"]["cli.print.stream"];
        assert_eq!(stream_entry["command"], "print stream");
        assert_eq!(stream_entry["implemented"], true);
        assert_eq!(stream_entry["available"], true);
        assert_eq!(
            stream_entry["verified"],
            cfg!(all(target_os = "macos", target_arch = "aarch64"))
        );
        assert_eq!(stream_entry["contract"]["effect"], "submit");
        assert_eq!(stream_entry["contract"]["output"]["mode"], "ndjson");
        assert_eq!(stream_entry["implementations"][0]["id"], "cli");

        let other = report("other", None, None, None);
        assert_eq!(other["reference"]["cli.print"]["verified"], false);
        assert_eq!(other["reference"]["cli.print.stream"]["verified"], false);
    }

    #[test]
    fn interactive_invocations_and_overlaps_maintain_inventory_integrity() {
        let r = report(TARGET, None, None, None);
        let reference = r["reference"].as_object().unwrap();
        let mut ids = std::collections::BTreeSet::new();
        for &(canonical, id, usage, source) in super::super::capabilities::interactive::INVOCATIONS
        {
            assert!(ids.insert(id) && !reference.contains_key(id));
            assert!(
                reference[canonical]["invocations"]
                    .as_array()
                    .unwrap()
                    .contains(&json!({"id": id, "usage": usage, "source": source}))
            );
        }

        // Specific deduplicated alias preserves exact ID/source and corrected usage.
        assert!(!reference.contains_key("interactive.key.chat.clear-input"));
        let clear_screen = &reference["interactive.key.chat.clear-screen"];
        let clear_invocations = clear_screen["invocations"].as_array().unwrap();
        assert_eq!(clear_invocations.len(), 1);
        assert_eq!(
            clear_invocations[0]["id"],
            "interactive.key.chat.clear-input"
        );
        assert_eq!(clear_invocations[0]["source"], "chat:clearInput");
        assert!(
            clear_invocations[0]["usage"]
                .as_str()
                .unwrap()
                .contains("does not clear composer input")
        );

        // Prompt submit/queue remain distinct from draft-state keybindings.
        for distinct in [
            "interactive.key.chat.submit",
            "interactive.key.chat.queue-submit",
        ] {
            assert!(reference.contains_key(distinct), "missing {distinct}");
            assert!(reference[distinct].get("invocations").is_none());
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
                .tested_on("2.1.332", "fixture", "fixture"),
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
        let entry = describe(&DUAL, "fixture", TARGET, None, None, None);
        assert!(entry["interface"].is_null());
        assert_eq!(entry["implementations"].as_array().unwrap().len(), 2);
        assert_eq!(entry["implementations"][0]["verified"], false);
        assert_eq!(entry["implementations"][1]["verified"], entry["verified"]);
        assert_eq!(entry["available"], true);
    }
}
