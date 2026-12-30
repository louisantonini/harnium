use std::{
    env, fs,
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
};

#[test]
fn inventory_is_passive_ordered_and_matches_library() {
    let dir = env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("harnium-inventory-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let first = dir.join("first");
    let other = dir.join("other");
    let claude = dir.join("claude/versions/2.1.358");
    let codex = dir.join("standalone/releases/test/bin/codex");
    let agy = dir.join("Caskroom/antigravity-cli/1.5.15,123/agy");
    for file in [&claude, &codex, &agy, &other.join("codex")] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, b"#!/bin/sh\necho ran > marker\n").unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(
        dir.join("standalone/releases/test/codex-package.json"),
        br#"{"variant":"codex","entrypoint":"bin/codex","version":"0.180.0"}"#,
    )
    .unwrap();
    fs::create_dir(&first).unwrap();
    symlink(claude, first.join("claude")).unwrap();
    symlink(codex, first.join("codex")).unwrap();
    symlink(agy, first.join("agy")).unwrap();
    fs::write(other.join("claude"), "non executable").unwrap();
    let path = env::join_paths([&first, &first, &other]).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_harnctl"))
        .arg("installations")
        .current_dir(&dir)
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(!dir.join("marker").exists());
    let rows = harnium::harnesses::installations::discover(&path, None);
    assert_eq!(
        rows,
        serde_json::from_slice::<Vec<serde_json::Value>>(&output.stdout).unwrap()
    );
    let matches = |kind: &str| {
        rows.iter().find(|r| r["kind"] == kind).unwrap()["matches"]
            .as_array()
            .unwrap()
    };
    assert_eq!(matches("claude").len(), 1);
    assert_eq!(matches("claude")[0]["version"], "2.1.358");
    assert_eq!(matches("codex").len(), 2);
    assert_eq!(matches("codex")[0]["version"], "0.180.0");
    assert!(matches("codex")[1]["source"].is_null());
    assert_eq!(matches("antigravity")[0]["version"], "1.5.15");
    assert_eq!(matches("antigravity")[0]["source"], "Homebrew");
    let partial = harnium::harnesses::installations::discover(std::ffi::OsStr::new("."), None);
    assert!(
        partial
            .iter()
            .all(|r| r["incomplete"] == true && r["matches"].as_array().unwrap().is_empty())
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn harnctl_discovery_cannot_manage_installations() {
    let dir = tempfile::tempdir().unwrap();
    // Compare with a no-op executable under the same translation environment.
    let baseline = tempfile::tempdir().unwrap();
    assert!(Command::new("/usr/bin/true")
        .env_clear()
        .env("HOME", baseline.path())
        .status()
        .unwrap()
        .success());
    let result = Command::new(env!("CARGO_BIN_EXE_harnctl"))
        .env_clear()
        .env("HOME", dir.path())
        .args(["installations", "codex", "install"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Usage: harnctl installations"));
    fn entries(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut names = Vec::new();
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            assert!(entry.file_type().unwrap().is_dir());
            let name = std::path::PathBuf::from(entry.file_name());
            names.extend(entries(&entry.path()).into_iter().map(|p| name.join(p)));
            names.push(name);
        }
        names.sort();
        names
    }
    assert_eq!(entries(dir.path()), entries(baseline.path()));
}

#[test]
fn explicit_install_requires_a_new_absolute_target_and_stable_version() {
    use harnium::harnesses::installations::install;
    let dir = tempfile::tempdir().unwrap();
    let v = semver::Version::new(1, 2, 3);
    let output = dir.path().join("package");
    assert!(install(dir.path(), "claude", &v).is_err());
    assert!(install(std::path::Path::new("relative"), "claude", &v).is_err());
    assert!(install(&output, "unknown", &v).is_err());
    assert!(install(&output, "codex", &"1.2.3-beta".parse().unwrap()).is_err());
    assert!(!output.exists());
}
