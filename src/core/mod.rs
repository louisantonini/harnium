mod operation;
pub use operation::{Operation, Output};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const CONTRACT_VERSION: u32 = 1;
