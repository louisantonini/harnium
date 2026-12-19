use crate::{core::Result, transports::process};

pub fn capture(args: &[&str]) -> Result<String> {
    process::capture(super::super::NAME, args)
}
