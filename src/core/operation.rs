use super::Result;
use serde_json::Value;
use std::process::Command;

pub enum Output {
    Json(Value),
    Exec(Command),
}

type Handler = fn(&[String]) -> Result<Output>;

pub struct Operation {
    pub name: &'static str,
    pub usage: &'static str,
    pub source: &'static str,
    pub handler: Option<Handler>,
    pub accepts: Option<fn(&Value) -> bool>,
}

impl Operation {
    pub const fn new(
        name: &'static str,
        usage: &'static str,
        source: &'static str,
        handler: Handler,
    ) -> Self {
        Self {
            name,
            usage,
            source,
            handler: Some(handler),
            accepts: None,
        }
    }
    pub const fn targeted(mut self, accepts: fn(&Value) -> bool) -> Self {
        self.accepts = Some(accepts);
        self
    }
    pub const fn discovered(name: &'static str, usage: &'static str, source: &'static str) -> Self {
        Self {
            name,
            usage,
            source,
            handler: None,
            accepts: None,
        }
    }
}
