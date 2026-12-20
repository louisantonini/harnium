mod config;
mod defaults;
use crate::core::Binding;

pub const OPERATIONS: &[Binding] = &[config::OPERATION, defaults::OPERATION];
