mod binding;
pub mod contract;
pub mod process;
pub mod supervisor;
mod execution;
mod inputs;
pub use binding::{Binding, Interface};
pub use execution::{Inputs, Output, Streams, Target};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
