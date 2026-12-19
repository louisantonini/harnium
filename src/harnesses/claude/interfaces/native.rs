use crate::{
    core::{Output, Result},
    transports::process,
};
pub fn capture(args: &[&str]) -> Result<String> {
    process::capture(super::super::NAME, args)
}
pub fn json(args: &[&str]) -> Result<Output> {
    Ok(Output::Json(serde_json::from_str(&capture(args)?)?))
}
