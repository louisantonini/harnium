mod config;
mod defaults;
use crate::core::Binding;

pub const BINDINGS: &[Binding] = &[config::BINDING, defaults::BINDING];
