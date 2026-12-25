use semver::VersionReq;
use std::collections::BTreeMap;

const DEPENDENCIES: &[(&str, &str, Option<&str>)] = &[
    ("claude.claude", "CLAUDE_REQUIREMENT", None),
    ("codex.codex", "CODEX_REQUIREMENT", None),
    ("antigravity.agy", "ANTIGRAVITY_REQUIREMENT", None),
    (
        "claude.@anthropic-ai/claude-agent-sdk",
        "CLAUDE_SDK_REQUIREMENT",
        Some("CLAUDE_SDK_SHA256"),
    ),
];

fn pin(name: &str, value: &str) {
    assert!(
        value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid {name}"
    );
    println!("cargo:rustc-env={name}={value}");
}

fn pin_requirement(name: &str, value: &str) {
    VersionReq::parse(value)
        .unwrap_or_else(|err| panic!("invalid semver requirement for {name} ({value}): {err}"));
    println!("cargo:rustc-env={name}={value}");
}

fn revision() {
    use std::process::Command;
    // Exclude the two target directories and local toolchains from Cargo's watches.
    for dir in [".", "host"] {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            if !matches!(
                entry.file_name().to_str(),
                Some("target" | ".toolchain" | ".local" | ".git" | "host")
            ) {
                println!("cargo:rerun-if-changed={}", entry.path().display());
            }
        }
    }
    if std::path::Path::new(".git").exists() {
        let git = |args: &[&str]| {
            let out = Command::new("git").args(args).output().ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        };
        let branch = git(&["symbolic-ref", "-q", "HEAD"]);
        for name in ["HEAD", "index", "packed-refs"]
            .into_iter()
            .chain(branch.as_deref())
        {
            if let Some(path) = git(&["rev-parse", "--git-path", name])
                && std::path::Path::new(&path).is_file()
            {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
    let out = Command::new("sh")
        .arg("release/revision.sh")
        .output()
        .expect("read source revision");
    assert!(out.status.success(), "failed to determine source revision");
    println!(
        "cargo:rustc-env=HARNIUM_REVISION={}",
        String::from_utf8(out.stdout).unwrap().trim()
    );
}

fn main() {
    revision();
    println!("cargo:rerun-if-changed=catalog/dependencies.csv");
    let mut reader = csv::Reader::from_path("catalog/dependencies.csv")
        .expect("failed to open catalog/dependencies.csv");
    let headers = reader
        .headers()
        .expect("failed to read catalog/dependencies.csv headers");
    assert_eq!(
        headers.iter().collect::<Vec<_>>(),
        ["key", "requirement", "sha256", "platform"],
        "unexpected headers in catalog/dependencies.csv"
    );

    let mut rows = BTreeMap::new();
    for result in reader.records() {
        let record = result.expect("failed to read catalog/dependencies.csv row");
        let key = &record[0];
        assert!(
            rows.insert(
                key.to_owned(),
                (
                    record[1].to_owned(),
                    record[2].to_owned(),
                    record[3].to_owned(),
                )
            )
            .is_none(),
            "duplicate dependency key in catalog/dependencies.csv: {key}"
        );
    }

    for &(key, req_env, sha_env) in DEPENDENCIES {
        let (requirement, sha256, platform) = rows
            .remove(key)
            .unwrap_or_else(|| panic!("missing dependency key in catalog/dependencies.csv: {key}"));
        pin_requirement(req_env, &requirement);
        if let Some(name) = sha_env {
            assert!(
                platform.is_empty(),
                "unexpected platform for SDK dependency {key}: {platform}"
            );
            pin(name, &sha256);
        } else {
            assert!(
                !platform.is_empty(),
                "missing platform for CLI dependency {key}"
            );
        }
    }

    assert!(
        rows.is_empty(),
        "unexpected dependency keys in catalog/dependencies.csv: {:?}",
        rows.keys().collect::<Vec<_>>()
    );
}
