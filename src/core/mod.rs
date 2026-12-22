mod binding;
pub mod contract;
pub mod process;
pub mod supervisor;
pub use binding::{Binding, Interface,  Output, Revision, Target};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
