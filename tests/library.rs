//! Exercise the library from a separate crate without constructing CLI arguments.
use harnium::{
    core::{Inputs, Output, Result, Streams},
    harnesses::HARNESSES,
};
use serde_json::{Value, json};
use std::{
    fs,
    os::{fd::AsFd, unix::fs::PermissionsExt},
    process::Command,
};

fn invoke(name: &str, member: &str, inputs: Inputs, streams: &mut Streams<'_>) -> Result<Output> {
    let harness = HARNESSES.iter().find(|h| h.name == name).unwrap();
    let binding = harness
        .interfaces
        .iter()
        .flat_map(|i| i.bindings())
        .find(|b| b.name == member)
        .unwrap();
    harness.execute(binding, &inputs, streams)?.result
}

fn input(name: &str, value: &str) -> Inputs {
    let mut inputs = Inputs::default();
    inputs.values.insert(name.into(), vec![value.into()]);
    inputs
}

#[test]
fn rust_caller() -> Result<()> {
    // Limit PATH changes to a child of this test binary.
    if std::env::var_os("HARNIUM_LIBRARY_FIXTURE").is_none() {
        let dir = std::env::temp_dir().join(format!("harnium-library-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let result = (|| -> Result<_> {
            for (name, requirement) in [
                ("codex", env!("CODEX_REQUIREMENT")),
                ("claude", env!("CLAUDE_REQUIREMENT")),
                ("agy", env!("ANTIGRAVITY_REQUIREMENT")),
            ] {
                let script = dir.join(name);
                let requirement = semver::VersionReq::parse(requirement).unwrap();
                let version = requirement
                    .comparators
                    .iter()
                    .map(|c| {
                        semver::Version::new(c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0))
                    })
                    .find(|version| requirement.matches(version))
                    .expect("fixture needs a concrete supported version");
                fs::write(
                    &script,
                    format!("#!/bin/sh\n[ \"$1\" = --version ] || exit 1\necho '{version}'\n"),
                )?;
                fs::set_permissions(script, fs::Permissions::from_mode(0o700))?;
            }
            Ok(Command::new(std::env::current_exe()?)
                .args(["--exact", "rust_caller"])
                .current_dir(&dir)
                .env("HARNIUM_LIBRARY_FIXTURE", &dir)
                .env("PATH", &dir)
                .status()?)
        })();
        fs::remove_dir_all(&dir)?;
        assert!(result?.success());
        return Ok(());
    }

    let fixture = std::path::PathBuf::from(std::env::var_os("HARNIUM_LIBRARY_FIXTURE").unwrap());
    assert_eq!(std::env::current_dir()?, fixture.canonicalize()?);
    assert!(
        fixture
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("harnium-library-")
    );
    let id = "019d0000-0000-7000-8000-000000000001";
    let child = "019d0000-0000-7000-8000-000000000002";
    fs::write(
        "rollout",
        json!({"type":"session_meta","payload":{"id":id}}).to_string(),
    )?;
    fs::write(
        "events",
        json!({"rootConversationId":id,"conversationId":child,"hookEventName":"Stop"}).to_string()
            + "\n",
    )?;
    let events = fs::File::open("events")?;
    let mut bytes = Vec::new();
    let mut items = Vec::new();
    let mut streams = Streams {
        supervisor: None,
        input: Some(events.as_fd()),
        output: &mut bytes,
        event: &mut |v| {
            items.push(v);
            Ok(())
        },
        disconnected: &|| Ok(false),
    };
    let Output::Json(raw) = invoke(
        "codex",
        "session.rollout.identity",
        input("file", "rollout"),
        &mut streams,
    )?
    else {
        panic!()
    };
    assert_eq!(raw, json!({"file":"rollout","thread_id":id}));
    assert!(matches!(
        invoke(
            "claude",
            "reload_skills",
            input("REQUEST_ID", "test"),
            &mut streams
        )?,
        Output::Streamed
    ));
    assert!(matches!(
        invoke(
            "antigravity",
            "subagents.events",
            input("root", id),
            &mut streams
        )?,
        Output::Streamed
    ));
    let Output::Exec(command) =
        invoke("antigravity", "launch.acp", Inputs::default(), &mut streams)?
    else {
        panic!()
    };
    assert_eq!(command.get_program(), "agy");
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?["request_id"],
        "test"
    );
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["child"], child);
    assert!(items[0].get("meta").is_none());
    Ok(())
}
