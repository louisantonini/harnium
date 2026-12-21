mod binding;
pub mod contract;
pub mod discovery;
pub mod process;
pub mod scope;
pub mod supervisor;
pub use binding::{Binding, Implementation, Interface, Mechanism, Output, Revision, Target};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
