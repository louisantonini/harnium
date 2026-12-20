use super::{Access, GROUPS, NAME, TARGET};
use crate::core::contract::*;
use crate::core::inventory;
use crate::core::{Implementation, Operation, Output, Target};
use serde_json::{Value, json};

// Evidence is pinned independently of the rolling target. Changing TARGET cannot renew it.
const TESTED: &str = "2.1.332";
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
    }))
    .tested_on("2.1.332", "tests/claude.py", "native CLI"),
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
    let tested = installed == TESTED
        && installed == TARGET
        && cfg!(all(target_os = "macos", target_arch = "aarch64"));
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
    let mut checked_hooks = Vec::new();
    if tested {
        for &(event, _, _) in HOOKS {
            if !checked_hooks.contains(&event) {
                checked_hooks.push(event);
            }
        }
    }
    let Value::Object(details) = json!({
        "instance_id":instance.and_then(|row|row["id"].as_str()),
        "checked_hooks":checked_hooks,
        "hook_checks":HOOKS.iter().map(|(name,scope,test)|json!({
            "event":name,"scope":scope,"test":test,"verified":tested,"command":"cli launch","implementation":"cli"
        })).collect::<Vec<_>>(),
        "tested_version":TESTED,
        "limits":[
            "Verification is scoped to the exercised implementation and fixture. Access summaries cover implemented routes only.",
            "Sources describe the reference revision. Discovery is incomplete.",
            "Capability counts include independently exposed launch controls. Native passthrough alone earns no coverage.",
            "Hook checks verify specific responses through cli launch. Other event responses remain unverified.",
            "Inspector availability confirms access and launch revision only. UI state can change.",
            "The inspector socket grants full debugger access to anyone who can connect.",
            "Interactive session discovery reads the Claude sessions registry and cannot attach to sessions started without an opt-in --inspect-socket.",
            "SDK query methods require an SDK session."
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
            let mut ids = std::collections::BTreeSet::new();
            for route in op.implementation.iter().copied() {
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
            assert_eq!(entry["command"], "cli launch");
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
        assert_eq!(entry["command"], "cli launch");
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
        assert_eq!(entry["command"], "cli launch");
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
        assert_eq!(entry["command"], "cli launch");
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
        assert_eq!(entry["command"], "cli launch");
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
        assert_eq!(entry["command"], "cli launch");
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
        assert_eq!(entry["command"], "cli launch");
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
        assert_eq!(entry["command"], "registry session discover");
        assert_eq!(entry["implemented"], true);
        assert_eq!(entry["available"], true);
        assert_eq!(entry["verified"], expected_verified);
        assert_eq!(entry["implementation"]["id"], "sessions-registry");
        assert_eq!(entry["implementation"]["test"], "tests/claude_discover.py");

        let other = report("other", None, None, None);
        assert_eq!(other["reference"]["session.discover"]["verified"], false);
    }

    #[test]
    fn cli_auth_status_is_scoped_and_version_gated() {
        let current = report(TARGET, None, None, None);
        let expected_verified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        let entry = &current["reference"]["cli.auth.status"];
        assert_eq!(entry["command"], "cli auth status");
        assert_eq!(entry["implemented"], true);
        assert_eq!(entry["available"], true);
        assert_eq!(entry["verified"], expected_verified);
        assert_eq!(entry["implementation"]["id"], "cli");
        assert_eq!(entry["implementation"]["test"], "tests/claude_auth.py");
        assert_eq!(
            entry["implementation"]["scope"],
            "logged-out isolated fake home"
        );

        let other = report("other", None, None, None);
        assert_eq!(other["reference"]["cli.auth.status"]["verified"], false);
    }

    #[test]
    fn cli_agents_verification_tracks_installed_revision() {
        let current = report(TARGET, None, None, None);
        let entry = &current["reference"]["cli.agents"];
        assert_eq!(entry["command"], "cli agents");
        assert_eq!(entry["implemented"], true);
        assert_eq!(entry["available"], true);
        assert_eq!(
            entry["verified"],
            cfg!(all(target_os = "macos", target_arch = "aarch64"))
        );
        assert_eq!(entry["implementation"]["id"], "cli");
        assert_eq!(entry["implementation"]["test"], "tests/claude_agents.py");

        let other = report("other", None, None, None);
        assert_eq!(other["reference"]["cli.agents"]["verified"], false);
    }

    #[test]
    fn cli_print_and_stream_verification_tracks_installed_revision() {
        let current = report(TARGET, None, None, None);

        let print_entry = &current["reference"]["cli.print"];
        assert_eq!(print_entry["command"], "cli print");
        assert_eq!(print_entry["implemented"], true);
        assert_eq!(print_entry["available"], true);
        assert_eq!(
            print_entry["verified"],
            cfg!(all(target_os = "macos", target_arch = "aarch64"))
        );
        assert_eq!(print_entry["contract"]["effect"], "submit");
        assert_eq!(print_entry["contract"]["output"]["mode"], "json");
        assert_eq!(print_entry["implementation"]["id"], "cli");

        let stream_entry = &current["reference"]["cli.print.stream"];
        assert_eq!(stream_entry["command"], "cli print stream");
        assert_eq!(stream_entry["implemented"], true);
        assert_eq!(stream_entry["available"], true);
        assert_eq!(
            stream_entry["verified"],
            cfg!(all(target_os = "macos", target_arch = "aarch64"))
        );
        assert_eq!(stream_entry["contract"]["effect"], "submit");
        assert_eq!(stream_entry["contract"]["output"]["mode"], "ndjson");
        assert_eq!(stream_entry["implementation"]["id"], "cli");

        let other = report("other", None, None, None);
        assert_eq!(other["reference"]["cli.print"]["verified"], false);
        assert_eq!(other["reference"]["cli.print.stream"]["verified"], false);
    }
}
