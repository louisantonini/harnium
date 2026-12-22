//! Parser contract export and contract checks.
use super::HARNESSES;
use crate::core::{Revision, Target};
use serde_json::{Value, json};

fn declarations(name: &str) -> Value {
    let harness = HARNESSES.iter().find(|h| h.name == name).unwrap();
    let revision = match name {
        "claude" => env!("CLAUDE_REVISION"),
        "codex" => env!("CODEX_REVISION"),
        "antigravity" => env!("ANTIGRAVITY_REVISION"),
        _ => unreachable!(),
    };
    let mut result = json!({"reference_version": revision, "interfaces": {}, "commands": {}, "compatibility": {}});
    for interface in harness.interfaces {
        let ns = interface.name;
        result["compatibility"][ns] = match interface.revision {
            Revision::Unchecked => json!({"check":"none"}),
            Revision::ExactCli(r) => json!({"check":"cli","revision":r}),
            Revision::Package(r) => json!({"check":"package","revision":r}),
        };
        for b in interface.bindings() {
            if let Some(contract) = b.contract {
                assert!(result["commands"][contract.path].is_null());
                result["commands"][contract.path] = json!(b.name);
            }
            assert!(result["interfaces"][ns][b.name].is_null());
            result["interfaces"][ns][b.name] = json!({
                "namespace": ns, "command": b.command(), "parameter": b.parameter,
                "usage": b.usage, "contract": b.contract.map(|c| c.describe_for(interface)),
                "requires_instance": matches!(b.target, Target::Session {..} | Target::Socket(_)),
            });
        }
    }
    result
}

#[test]
#[ignore = "invoked by verification.contracts"]
fn export() {
    let mut index = json!({});
    for h in HARNESSES {
        index[h.name] = declarations(h.name);
    }
    std::fs::write(
        std::env::var_os("HARNCTL_CONTRACTS_OUTPUT").unwrap(),
        index.to_string(),
    )
    .unwrap();
}

fn input<'a>(binding: &'a Value, name: &str) -> &'a Value {
    binding["contract"]["inputs"]
        .as_array()
        .expect("inputs array")
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("missing input {name}"))
}

#[test]
fn antigravity_acp_turn_start_preserves_contextual_help_and_symmetric_conflicts() {
    let report = declarations("antigravity");
    let turn_start = &report["interfaces"]["acp"]["acp.turn.prompt"];

    let session = input(turn_start, "session");
    let load_session = input(turn_start, "load-session");
    assert_eq!(session["conflicts"], json!(["load-session"]));
    assert_eq!(load_session["conflicts"], json!(["session"]));

    let session_desc = session["description"]
        .as_str()
        .expect("session description");
    assert!(
        session_desc.starts_with("Resume an existing session by ID without replaying history"),
        "unexpected session description: {session_desc}"
    );
    assert_ne!(
        session_desc,
        report["interfaces"]["acp"]["acp.session.resume"]["usage"]
            .as_str()
            .unwrap()
    );
    let load_desc = load_session["description"]
        .as_str()
        .expect("load-session description");
    assert!(
        load_desc
            .starts_with("Load an existing session by ID with history replay before prompting"),
        "unexpected load-session description: {load_desc}"
    );

    for name in [
        "model",
        "effort",
        "mode",
        "include-context",
        "cancel-grace-ms",
    ] {
        assert!(
            input(turn_start, name)["description"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "expected description for {name}"
        );
    }
}

#[test]
fn claude_and_codex_bindings_emit_symmetric_conflicts_and_input_descriptions() {
    let claude = declarations("claude");
    let launch = &claude["interfaces"]["cli"]["launch"];
    for name in [
        "system-prompt",
        "system-prompt-file",
        "append-system-prompt",
        "append-system-prompt-file",
    ] {
        let conflicts = input(launch, name)["conflicts"]
            .as_array()
            .expect("conflicts array");
        assert_eq!(conflicts.len(), 3, "{name} conflicts: {conflicts:?}");
    }

    let discover = &claude["interfaces"]["registry"]["session.discover"];
    assert_eq!(
        input(discover, "discover-inspector")["conflicts"],
        json!(["socket"])
    );
    assert_eq!(
        input(discover, "socket")["conflicts"],
        json!(["discover-inspector"])
    );

    let codex = declarations("codex");
    let loaded = &codex["interfaces"]["app-server"]["session.thread.loaded.list"];
    assert_eq!(input(loaded, "socket")["conflicts"], json!(["codex-home"]));
    assert_eq!(input(loaded, "codex-home")["conflicts"], json!(["socket"]));

    let instances = &codex["interfaces"]["process"]["instance.process.list"];
    assert_eq!(
        input(instances, "codex-home")["conflicts"],
        json!(["socket"])
    );
    assert_eq!(
        input(instances, "socket")["conflicts"],
        json!(["codex-home"])
    );
}
