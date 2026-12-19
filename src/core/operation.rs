use super::{Result, contract::Contract};
use serde_json::Value;
use std::process::Command;

pub enum Output {
    Json(Value),
    Streamed,
    Exec(Command),
}

type Handler = fn(&[String]) -> Result<Output>;

pub enum Target {
    Global(Handler),
    Library(fn(&clap::ArgMatches) -> Result<Output>),
    Session {
        include_stopped: bool,
        accepts: fn(&Value) -> bool,
        handle: fn(&[String], Value) -> Result<Output>,
    },
    Socket(&'static str),
}

pub struct Evidence {
    pub version: &'static str,
    pub test: &'static str,
    pub scope: &'static str,
}

pub struct Implementation {
    pub id: &'static str,
    pub interface: &'static str,
    pub custom: bool,
    pub target: Target,
    pub tested: Option<Evidence>,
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
    pub const fn tested_on(
        mut self,
        revision: &'static str,
        test: &'static str,
        scope: &'static str,
    ) -> Self {
        self.tested = Some(Evidence {
            version: revision,
            test,
            scope,
        });
        self
    }
}

pub struct Operation {
    pub name: &'static str,
    pub usage: &'static str,
    pub source: &'static str,
    pub contract: Option<Contract>,
    pub parameter: Option<&'static str>,
    pub implementation: Option<&'static Implementation>,
    pub parent: Option<&'static str>,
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
            contract: None,
            parameter: None,
            parent: None,
            implementation: match implementations {
                [] => None,
                [binding] => Some(binding),
                _ => panic!("declare each interface binding separately"),
            },
        }
    }
    pub const fn discovered(name: &'static str, usage: &'static str, source: &'static str) -> Self {
        Self::new(name, usage, source, &[])
    }

    pub const fn bind(mut self, contract: Contract) -> Self {
        self.contract = Some(contract);
        self
    }
    pub const fn parameter(mut self, parent: &'static str, name: &'static str) -> Self {
        self.parent = Some(parent);
        self.parameter = Some(name);
        self
    }
    pub fn implemented(&self) -> bool {
        self.implementation.is_some()
    }

    pub fn command(&self) -> Option<&'static str> {
        self.contract.map(|spec| spec.path).or(self.parent)
    }

    pub fn require(
        &self,
        eligible: impl FnOnce(&Implementation) -> Result<bool>,
    ) -> Result<&'static Implementation> {
        let binding = self
            .implementation
            .ok_or_else(|| format!("{} is not implemented", self.name))?;
        if !eligible(binding)? {
            return Err("binding unavailable for this session".into());
        }
        Ok(binding)
    }
}
