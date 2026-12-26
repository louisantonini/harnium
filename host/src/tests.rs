use super::*;
use std::io::Write;
use std::os::unix::net::UnixStream;

#[test]
fn nested_moves_are_atomic() {
    let mut tree = layout::Layout::default();
    tree.add("a", "");
    tree.add("b", "");
    let root = tree
        .edit(&json!({"action":"group","name":"Root","before":"a"}))
        .unwrap();
    let child = tree
        .edit(&json!({"action":"group","name":"Nested","parent":root,"id":"a"}))
        .unwrap();
    tree.edit(&json!({"action":"move","id":"b","parent":child,"before":"a"}))
        .unwrap();
    tree.edit(&json!({"action":"rename","id":"a","name":"Build"}))
        .unwrap();
    let before = tree.0.clone();
    assert!(tree.check("missing").is_err());
    for change in [
        json!({"action":"move","id":root,"parent":child}),
        json!({"action":"group","id":root,"parent":child,"name":"Loop"}),
        json!({"action":"move","id":"a","parent":"b"}),
        json!({"action":"move","id":"a","before":"b"}),
        json!({"action":"ungroup","id":"b"}),
        json!({"action":"rename","id":child,"name":" "}),
    ] {
        assert!(tree.edit(&change).is_err());
        assert_eq!(tree.0, before)
    }
    for id in [child, root] {
        tree.edit(&json!({"action":"ungroup","id":id})).unwrap();
    }
    assert_eq!(tree.0.len(), 2);
    assert_eq!(tree.0[0]["id"], "b");
    assert_eq!(tree.0[1]["name"], "Build");
    assert!(tree.0.iter().all(|v| v["parent"] == ""));
}
#[test]
fn keyboard_modes_survive_reattachment() {
    let size = Size(80, 24);
    let mut source = Screen::new(size);
    source.feed(b"\x1b[>");
    source.feed(b"7u");
    assert!(source.snapshot().contains("\x1b[>7u"));
    source.feed(b"\x1b[?1049h\x1b[>31u");
    let mut restored = Screen::new(size);
    restored.feed(source.snapshot().as_bytes());
    assert_eq!(restored.feed(b"\x1b[?u").1, b"\x1b[?31u");
    restored.feed(b"\x1b[?1049l");
    assert_eq!(restored.feed(b"\x1b[?u").1, b"\x1b[?7u");
    restored.feed(b"\x1b[<u");
    assert_eq!(restored.feed(b"\x1b[?u").1, b"\x1b[?0u");
    assert_eq!(restored.snapshot(), Screen::new(size).snapshot());
}

#[test]
fn split_mouse_modes_survive_reattachment() {
    let mut s = Screen::new(Size(80, 24));
    s.feed(b"\x1b[?1003h\x1b[?10");
    s.feed(b"06h");
    assert!(s.snapshot().contains("\x1b[?1003h"));
    for (input, expected) in [
        ("", true),
        ("\x1b[?1006l", false),
        ("\x1b[?1002;1006h", true),
        ("\x1bc", false),
    ] {
        s.feed(input.as_bytes());
        assert_eq!(s.snapshot().contains("\x1b[?1006h"), expected);
    }
}
#[test]
fn shell_executable_and_resume_validation() {
    assert!(!launch::shells().is_empty());
    let shell = |path: &str, id: &str| {
        launch::command(
            &json!({"kind":"zsh","resume":id}),
            Path::new("/"),
            path,
            None,
            launch::Session {
                socket: Path::new("/tmp/test"),
                id: "shell",
                operator: false,
            },
        )
    };
    for bad in ["sh", "/bin", "/bin/sh -c true", ""] {
        assert!(shell(bad, "").is_err())
    }
    assert!(shell("/bin/sh", &uuid()).is_err());
    let cmd = shell("/bin/sh", "").unwrap();
    assert_eq!(cmd.get_program(), "/bin/sh");
    assert_eq!(cmd.get_args().next().unwrap(), "-l");
    assert!(
        cmd.get_envs()
            .any(|(k, v)| k == "SHELL" && v.unwrap() == "/bin/sh")
    );
}
#[test]
fn private_status_channel_is_scoped_to_terminal() {
    let (tx, rx) = sync_channel(4);
    let status = pty::Status::new("term".into(), tx).unwrap();
    let path = status.path();
    let data = json!({"context_window":{"used_percentage":32.4},"cwd":"/tmp/é"});
    UnixStream::connect(&path)
        .unwrap()
        .write_all(data.to_string().as_bytes())
        .unwrap();
    let Event::Status(key, observed) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
        panic!()
    };
    assert_eq!(key, "term");
    assert_eq!(observed, data);
    drop(status);
    assert!(!path.parent().unwrap().exists());
}
#[test]
fn launch_flags_and_operator_isolation() {
    let (tx, _) = sync_channel(4);
    let status = pty::Status::new("term".into(), tx).unwrap();
    let command = |m: &Value, role: bool| {
        launch::command(
            m,
            Path::new("/"),
            "/bin/sh",
            Some(&status),
            launch::Session {
                socket: Path::new("/tmp/test"),
                id: "current-launch",
                operator: role,
            },
        )
    };
    let example = "# example\nClient summary";
    for kind in ["codex", "claude", "antigravity"] {
        for resume in ["".into(), uuid()] {
            for native in [true, false] {
                for role in [true, false] {
                    let cmd=command(&json!({"kind":kind,"resume":resume,"nativeScreen":native,"model":"example","effort":"low","clientGuide":example}),role).unwrap();
                    let args = cmd
                        .get_args()
                        .map(|s| s.to_str().unwrap())
                        .collect::<Vec<_>>();
                    let flag = |name: &str| args.windows(2).find(|a| a[0] == name).map(|a| a[1]);
                    let fresh = kind == "antigravity" && resume.is_empty();
                    assert_eq!(args[0] == "--new-agy", fresh);
                    let offset = if fresh { 3 } else { 0 };
                    assert_eq!(args[offset..offset + 3], [kind, "cli", "launch"]);
                    if kind == "antigravity" {
                        let dir = status.directory().join("awareness");
                        let skill = fs::read_to_string(
                            dir.join(".agents/skills/harnium-workspace/SKILL.md"),
                        )
                        .unwrap();
                        assert!(skill.contains("whoami") && skill.contains("HARNIUM_CLI"));
                        assert_eq!(skill.contains("Client summary"), role);
                        assert_eq!(skill.contains("operator --session"), role);
                        let (header, body) = skill.split_once("\n---\n").unwrap();
                        assert!(header.len() < 1024);
                        assert_eq!(header.contains("workspace controls"), role);
                        assert_eq!(body.contains(&guide::instructions(example)), role);
                        assert_eq!(body.contains("Client summary"), role);
                        if !fresh {
                            assert_eq!(
                                args.last().unwrap().to_string(),
                                format!("--add-dir={}", dir.display())
                            );
                        }
                    }
                    assert_eq!(args.contains(&"--inline"), kind == "codex" || !native);
                    assert_eq!(
                        flag("--resume"),
                        (!resume.is_empty()).then_some(resume.as_str())
                    );
                    assert_eq!(flag("--model"), role.then_some("example"));
                    assert_eq!(flag("--effort"), role.then_some("low"));
                    assert_eq!(
                        cmd.get_envs()
                            .any(|(k, v)| k == "HARNIUM_SOCKET" && v.unwrap() == "/tmp/test"),
                        role
                    );
                    assert_eq!(
                        format!("{cmd:?}").contains("Client summary"),
                        role && kind != "antigravity"
                    );
                    assert!(
                        cmd.get_envs()
                            .any(|(k, v)| k == "HARNIUM_SESSION_ID"
                                && v.unwrap() == "current-launch")
                    );
                    if kind != "antigravity" {
                        let context = cmd
                            .get_envs()
                            .find(|(k, _)| *k == "HARNCTL_SESSION_CONTEXT")
                            .unwrap()
                            .1
                            .unwrap()
                            .to_str()
                            .unwrap();
                        assert_eq!(context.contains(&guide::instructions(example)), role);
                        assert_eq!(context.contains("Client summary"), role);
                    }
                    assert!(!args.contains(&"--prompt-interactive"));
                    assert_eq!(args.contains(&"--session-context"), kind != "antigravity");
                    assert!(!args.contains(&"--append-system-prompt"));
                    assert_eq!(format!("{cmd:?}").contains("whoami"), kind != "antigravity");
                    assert!(!args.iter().any(|a| {
                        ["--sandbox", "--approval", "--ephemeral", "--dangerously"]
                            .iter()
                            .any(|f| a.starts_with(f))
                    }));
                    if kind == "codex" {
                        assert_eq!(
                            flag("--status-fields"),
                            Some("model-with-reasoning,context-used,current-dir")
                        );
                    } else {
                        assert_eq!(flag("--status-socket"), status.path().to_str())
                    }
                }
            }
        }
    }
    assert!(command(&json!({"kind":"codex","model":"--resume"}), true).is_err());
    assert!(command(&json!({"kind":"codex","resume":"bad"}), false).is_err());
}

#[test]
fn reattach_restores_alternate_screen_and_primary_scrollback() {
    let size = Size(80, 24);
    let mut source = Screen::new(size);
    for row in 0..100 {
        source.feed(format!("row-{row}\r\n").as_bytes());
    }
    source
        .feed("\x1b[31m界\x1b[0m\x1b[?1049h\x1b[2J\x1b[4;6H\x1b[?1003h\x1b[?1006hready".as_bytes());
    let mut restored = Screen::new(size);
    restored.feed(source.snapshot().as_bytes());
    assert_eq!(restored.lines(24)[3], "     ready");
    assert!(restored.snapshot().contains("\x1b[?1003h"));
    restored.feed(b"\x1b[?1049l");
    let rows = restored.lines(1500);
    assert_eq!(rows[0], "row-0");
    assert_eq!(rows[99], "row-99");
    assert_eq!(rows[100], "界");
    source.feed(b"\x1b[?1049l");
    assert_eq!(restored.snapshot(), source.snapshot());
}
