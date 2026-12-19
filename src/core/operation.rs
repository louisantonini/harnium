use super::Result;
use serde_json::Value;
use std::process::Command;

pub enum Output {
    Json(Value),
    Exec(Command),
}

type Handler = fn(&[String]) -> Result<Output>;

pub enum Target {
    Global(Handler),
    Session {
        include_stopped: bool,
        accepts: fn(&Value) -> bool,
        handle: fn(&[String], Value) -> Result<Output>,
    },
    Socket(Handler),
}

pub struct Implementation {
    pub id: &'static str,
    pub interface: &'static str,
    pub custom: bool,
    pub target: Target,
    pub tested: Option<&'static str>,
}

impl Implementation {
    pub const fn native(target: Target) -> Self {
        Self {
            id: "cli",
            interface: "native CLI",
            custom: false,
            target,
            tested: None,
        }
    }
    pub const fn tested_on(mut self, revision: &'static str) -> Self {
        self.tested = Some(revision);
        self
    }
}

pub struct Operation {
    pub name: &'static str,
    pub usage: &'static str,
    pub source: &'static str,
    pub implementations: &'static [Implementation],
}

impl Operation {
    pub const fn new(
        name: &'static str,
        usage: &'static str,
        source: &'static str,
        implementations: &'static [Implementation],
    ) -> Self {
        Self {
            name,
            usage,
            source,
            implementations,
        }
    }
    pub const fn discovered(name: &'static str, usage: &'static str, source: &'static str) -> Self {
        Self::new(name, usage, source, &[])
    }

    pub fn implemented(&self) -> bool {
        !self.implementations.is_empty()
    }

    pub fn select(
        &self,
        mut eligible: impl FnMut(&Implementation) -> Result<bool>,
    ) -> Result<&Implementation> {
        if !self.implemented() {
            return Err(format!("{} is not implemented", self.name).into());
        }
        for custom in [false, true] {
            for implementation in self.implementations {
                if implementation.custom == custom && eligible(implementation)? {
                    return Ok(implementation);
                }
            }
        }
        Err("operation unavailable for this session".into())
    }
}
