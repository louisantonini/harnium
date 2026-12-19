mod defaults;
mod marketplaces;
pub mod operations;
mod plugins;

use crate::core::{Output, Result};

fn native_json(args: &[&str]) -> Result<Output> {
    Ok(Output::Json(serde_json::from_str(&super::native(args)?)?))
}
