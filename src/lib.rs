mod child;
mod compatibility;
pub mod core;
pub mod harnesses;

/// Source revision shared by the library and harnctl.
pub const REVISION: &str = env!("HARNIUM_REVISION");
