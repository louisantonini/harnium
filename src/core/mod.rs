pub mod contract;
mod operation;
pub use operation::{Implementation, Operation, Output, Target};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const CONTRACT_VERSION: u32 = 1;
