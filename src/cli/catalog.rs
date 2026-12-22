//! Binding identity check against SQLite.
use super::HARNESSES;

#[test]
fn registered_bindings_match_sqlite() {
    use std::collections::BTreeSet;
    use std::process::Command;

    let output = Command::new("sqlite3")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-init",
            "/dev/null",
            "-readonly",
            "-batch",
            "-list",
            "-noheader",
            "catalog.sqlite3",
            "SELECT json_array(h.name, i.name, b.key) FROM bindings b
             LEFT JOIN interfaces i ON i.id = b.interface_id
             LEFT JOIN harnesses h ON h.id = i.harness_id",
        ])
        .output()
        .expect("sqlite3 is required to check the binding catalog");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut declared = BTreeSet::new();
    for row in String::from_utf8(output.stdout).unwrap().lines() {
        let id: [String; 3] = serde_json::from_str(row).expect("invalid binding identity");
        assert!(declared.insert(id), "duplicate SQLite binding {row}");
    }
    let mut registered = BTreeSet::new();
    for harness in HARNESSES {
        for interface in harness.interfaces {
            for binding in interface.bindings() {
                let id = [harness.name, interface.name, binding.name];
                assert!(
                    registered.insert(id.map(str::to_owned)),
                    "duplicate Rust binding {id:?}"
                );
            }
        }
    }
    assert!(
        declared == registered,
        "SQLite only: {:?}\nRust only: {:?}",
        declared.difference(&registered).collect::<Vec<_>>(),
        registered.difference(&declared).collect::<Vec<_>>(),
    );
}
