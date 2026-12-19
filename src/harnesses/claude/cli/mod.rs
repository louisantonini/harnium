mod available;
mod config;
mod configure;
mod defaults;
mod details;
mod marketplaces;
pub mod operations;
mod plugins;
mod prune;
mod tag;
mod validate;

use crate::core::{Output, Result};

fn native_json(args: &[&str]) -> Result<Output> {
    Ok(Output::Json(serde_json::from_str(&super::native(args)?)?))
}
