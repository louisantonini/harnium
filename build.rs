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
    println!("cargo:rerun-if-changed=catalog.sqlite3");
    let output = std::process::Command::new("sqlite3")
        .args([
            "-init",
            "/dev/null",
            "-readonly",
            "-json",
            "catalog.sqlite3",
            "SELECT name, revision, sdk_revision, sdk_sha256 FROM harnesses",
        ])
        .output()
        .expect("sqlite3 is required to read harness pins at build time");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let targets: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    for target in targets {
        let harness = target["name"].as_str().unwrap().to_uppercase();
        pin(&format!("{harness}_REVISION"), &target["revision"]);
        if !target["sdk_revision"].is_null() {
            pin(&format!("{harness}_SDK_REVISION"), &target["sdk_revision"]);
            pin(&format!("{harness}_SDK_SHA256"), &target["sdk_sha256"]);
        }
    }
}
