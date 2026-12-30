//! Binding identity check against catalog/bindings.csv.
use super::HARNESSES;

#[test]
fn registered_bindings_match_csv() {
    use std::collections::BTreeSet;
    use std::path::Path;

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog/bindings.csv");
    let mut reader = csv::Reader::from_path(&path).expect("failed to open catalog/bindings.csv");
    let headers = reader
        .headers()
        .expect("failed to read catalog/bindings.csv headers");
    assert_eq!(
        headers.iter().collect::<Vec<_>>(),
        ["key", "transparency", "cleanup"],
        "unexpected headers in catalog/bindings.csv"
    );

    let mut declared = BTreeSet::new();
    for result in reader.records() {
        let record = result.expect("failed to read catalog/bindings.csv row");
        let key = record[0].to_owned();
        assert!(
            declared.insert(key.clone()),
            "duplicate CSV binding {key}"
        );
    }

    let mut registered = BTreeSet::new();
    for harness in HARNESSES {
        for interface in harness.interfaces {
            for binding in interface.bindings() {
                let key = format!("{}.{}.{}", harness.name, interface.name, binding.name);
                assert!(
                    registered.insert(key.clone()),
                    "duplicate Rust binding {key}"
                );
            }
        }
    }

    assert!(
        declared == registered,
        "CSV only: {:?}\nRust only: {:?}",
        declared.difference(&registered).collect::<Vec<_>>(),
        registered.difference(&declared).collect::<Vec<_>>(),
    );
}
