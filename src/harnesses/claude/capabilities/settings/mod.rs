mod config;
mod defaults;
use crate::core::Binding;

pub const BINDINGS: &[Binding] = &[config::OPERATION, defaults::OPERATION];
