mod capabilities {
    pub mod acp;
    #[allow(dead_code)]
    pub mod acp_fork;
    #[allow(dead_code)]
    pub mod acp_options;
    #[allow(dead_code)]
    pub mod acp_permission;
    #[allow(dead_code)]
    pub mod acp_session;
    #[allow(dead_code)]
    pub mod acp_turn;
    pub mod extensions;
    pub mod launch;
    pub mod session;
}
pub mod interfaces;
#[allow(dead_code)]
pub mod acp_options_runtime;
#[allow(dead_code)]
pub mod acp_permission_client;
#[allow(dead_code)]
pub mod acp_runtime;

#[test]
fn provisional_inventory_has_unique_ids_and_sources() {
    use capabilities::{acp, extensions, launch, session};
    let mut ids = std::collections::HashSet::new();
    for group in [
        launch::INVENTORY,
        session::INVENTORY,
        extensions::INVENTORY,
        acp::INVENTORY,
    ] {
        for op in group {
            assert!(ids.insert(op.name), "duplicate {}", op.name);
            assert!(!op.source.is_empty() && !op.usage.is_empty(), "{}", op.name);
            assert!(!op.implemented());
        }
    }
}
