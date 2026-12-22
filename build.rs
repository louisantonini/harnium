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

fn main() {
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
