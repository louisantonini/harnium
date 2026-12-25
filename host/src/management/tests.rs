use super::*;

#[test]
#[ignore = "uses an isolated launchd job and a prebuilt debug host"]
fn isolated_restart() -> Result<()> {
    let tmp = tempfile::Builder::new()
        .prefix("hn")
        .tempdir_in("/private/tmp")?;
    let root = tmp.path();
    let folder = root.join("Library/Application Support/Harnium");
    transport::private(&folder)?;
    let name = format!("app.harnium.test.{}", uuid());
    let service = Service {
        home: root.to_owned(),
        folder: folder.clone(),
        bin: folder.join("bin"),
        links: root.join(".local/bin"),
        unit: root.join(format!("{name}.plist")),
        name,
    };
    struct Cleanup<'a>(&'a Service);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = self.0.deactivate();
        }
    }
    let _cleanup = Cleanup(&service);
    let release = root.join("release");
    fs::create_dir(&release)?;
    symlink(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug/harnium-host"),
        release.join("harnium-host"),
    )?;
    let fixture = release.join("harnctl");
    fs::write(
        &fixture,
        r#"#!/bin/sh
[ "$1" = --help ] && exit 0
while [ $# -gt 0 ]; do
  if [ "$1" = --session-socket ]; then
    /usr/bin/nc -U -w 1 "$2" <<END
{"session_id":"00000000-0000-0000-0000-000000000123"}
END
    break
  fi
  shift
done
exec cat
"#,
    )?;
    fs::set_permissions(fixture, fs::Permissions::from_mode(0o700))?;
    service.install(&release, true, false)?;
    let socket = UnixStream::connect(fs::read_to_string(folder.join("desktop"))?.trim())?;
    let (mut reader, _) = transport::handshake(socket)?;
    for msg in [
        json!({"op":"new","kind":"zsh","shell":"/bin/sh","cwd":root}),
        json!({"op":"new","kind":"codex","cwd":root,"resume":uuid()}),
        json!({"op":"supervisor","action":"start","kind":"codex","cwd":root}),
    ] {
        writeln!(reader.get_mut(), "{msg}")?
    }
    for _ in 0..50 {
        if folder.join("operator-4787.json").exists() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let (pid, state) = snapshot(&folder)?.unwrap();
    assert_eq!(active(&state).count(), 2);
    assert!(operator_session(&state).is_some());
    preflight(&folder, &state)?;
    let mut bad = state.clone();
    bad["role"]["live"]["conversation"] = json!(uuid());
    assert!(preflight(&folder, &bad).is_err());
    service.install(&release, false, true)?;
    service.stop(Some(pid))?;
    service.start()?;
    verify(&folder, &state)?;
    let (new_pid, _) = snapshot(&folder)?.unwrap();
    assert_ne!(pid, new_pid);
    service.stop(Some(new_pid))?;
    service.uninstall()?;
    assert!(folder.join("workspace-4787.json").is_file());
    assert!(!service.links.join("harnium").is_symlink());
    Ok(())
}
