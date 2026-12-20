use serde_json::Value;

fn pin(name: &str, value: &Value) {
    let value = value.as_str().expect("missing target pin");
    assert!(
        !value.is_empty() && !value.contains(char::is_whitespace),
        "invalid {name}"
    );
    println!("cargo:rustc-env={name}={value}");
}

fn main() {
    for harness in ["claude", "codex", "antigravity"] {
        let path = format!("inventory/{harness}/target.json");
        println!("cargo:rerun-if-changed={path}");
        let target: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        pin(
            &format!("{}_REVISION", harness.to_uppercase()),
            &target["revision"],
        );
        if harness == "claude" {
            pin("CLAUDE_SDK_REVISION", &target["sdk"]["revision"]);
            pin("CLAUDE_SDK_SHA256", &target["sdk"]["sha256"]);
        }
    }
}
