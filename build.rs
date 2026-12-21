use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

fn pin(name: &str, value: &Value) {
    let value = value.as_str().expect("missing target pin");
    assert!(
        !value.is_empty() && !value.contains(char::is_whitespace),
        "invalid {name}"
    );
    println!("cargo:rustc-env={name}={value}");
}

fn validate_id(kind: &str, value: &str, context: &str) {
    assert!(
        !value.is_empty() && !value.contains(char::is_whitespace),
        "invalid {kind} {value:?} in {context}"
    );
}

fn parse_derived(
    harness: &str,
    path: &str,
    bytes: &[u8],
    out: &mut BTreeSet<(String, String, String)>,
) {
    let root: Value = serde_json::from_slice(bytes)
        .unwrap_or_else(|err| panic!("malformed JSON in {path}: {err}"));
    let interfaces = root
        .as_object()
        .unwrap_or_else(|| panic!("{path}: expected top-level object"));
    for (interface, ids) in interfaces {
        validate_id("interface", interface, path);
        let ids = ids
            .as_array()
            .unwrap_or_else(|| panic!("{path}: interface {interface} must map to an array"));
        for item in ids {
            let id = item
                .as_str()
                .unwrap_or_else(|| panic!("{path}: interface {interface} entries must be strings"));
            validate_id("binding ID", id, path);
            assert!(
                out.insert((harness.to_owned(), interface.clone(), id.to_owned())),
                "{path}: duplicate derived binding ({harness}, {interface}, {id})"
            );
        }
    }
}

fn main() {
    let mut derived = BTreeSet::new();
    for harness in ["claude", "codex", "antigravity"] {
        let target_path = format!("catalog/{harness}/target.json");
        println!("cargo:rerun-if-changed={target_path}");
        let target: Value = serde_json::from_slice(&std::fs::read(&target_path).unwrap()).unwrap();
        pin(
            &format!("{}_REVISION", harness.to_uppercase()),
            &target["revision"],
        );
        if harness == "claude" {
            pin("CLAUDE_SDK_REVISION", &target["sdk"]["revision"]);
            pin("CLAUDE_SDK_SHA256", &target["sdk"]["sha256"]);
        }

        let derived_path = format!("catalog/{harness}/derived.json");
        println!("cargo:rerun-if-changed={derived_path}");
        let bytes = std::fs::read(&derived_path)
            .unwrap_or_else(|err| panic!("failed to read {derived_path}: {err}"));
        parse_derived(harness, &derived_path, &bytes, &mut derived);
    }

    let mut generated =
        String::from("pub(crate) const DERIVED_BINDINGS: &[(&str, &str, &str)] = &[\n");
    for (harness, interface, id) in &derived {
        generated.push_str(&format!("    ({harness:?}, {interface:?}, {id:?}),\n"));
    }
    generated.push_str("];\n");

    let out_dir = std::env::var_os("OUT_DIR").expect("missing OUT_DIR");
    std::fs::write(Path::new(&out_dir).join("derived.rs"), generated)
        .expect("failed to write derived.rs");
}
