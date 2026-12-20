mod binding;
pub mod contract;
pub mod discovery;
pub use binding::{Binding, Implementation, Output, Target};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const CONTRACT_VERSION: u32 = 3;
