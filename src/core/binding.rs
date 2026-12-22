use super::{Result, contract::Contract};
use serde_json::Value;
use std::process::Command;

pub enum Output {
    Json(Value),
    Streamed,
    Exec(Command),
}

type Handler = fn(&[String]) -> Result<Output>;

#[derive(Clone, Copy)]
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

#[derive(Clone, Copy)]
pub enum Revision {
    Unchecked,
    ExactCli(&'static str),
    Package(#[cfg_attr(not(test), allow(dead_code))] &'static str),
}

impl Revision {
    pub fn allows_cli(self, installed: &str) -> bool {
        !matches!(self, Self::ExactCli(expected) if installed != expected)
    }

    pub fn check_cli(self, installed: fn() -> Result<String>, error: &str) -> Result<()> {
        if let Self::ExactCli(expected) = self {
            let actual = installed()?;
            if !self.allows_cli(&actual) {
                return Err(format!("{error} {actual} (expected {expected})").into());
            }
        }
        Ok(())
    }
}

pub struct Interface {
    pub revision: Revision,
    pub name: &'static str,
    pub summary: &'static str,
    entries: &'static [&'static [Binding]],
}

impl Interface {
    pub const fn new(
        name: &'static str,
        revision: Revision,
        entries: &'static [&'static [Binding]],
    ) -> Self {
        Self {
            name,
            revision,
            summary: "",
            entries,
        }
    }

    pub const fn about(mut self, summary: &'static str) -> Self {
        self.summary = summary;
        self
    }

    pub fn bindings(&self) -> impl Iterator<Item = &'static Binding> {
        self.entries
            .iter()
            .flat_map(|entries| entries.iter())
            .inspect(|op| {
                assert_eq!(op.namespace(), self.name, "misplaced binding {}", op.name);
            })
    }

    pub fn accepts(&self, prefix: &str) -> bool {
        self.name == prefix
    }
}

pub struct Binding {
    pub name: &'static str,
    pub usage: &'static str,
    pub contract: Option<Contract>,
    pub parameter: Option<&'static str>,
    pub target: &'static Target,
    pub parent: Option<&'static str>,
}

impl Binding {
    pub const fn new(
        name: &'static str,
        usage: &'static str,
        target: &'static Target,
    ) -> Self {
        Self {
            target,
            name,
            usage,
            contract: None,
            parameter: None,
            parent: None,
        }
    }

    pub fn namespace(&self) -> &'static str {
        self.command().unwrap().split_once(' ').expect("missing interface prefix").0
    }

    pub const fn bind(mut self, contract: Contract) -> Self {
        self.contract = Some(contract);
        self
    }
    pub const fn input(
        &self,
        name: &'static str,
        parameter: &'static str,
        usage: &'static str,
    ) -> Self {
        Self {
            name,
            usage,
            target: self.target,
            parent: Some(
                self.contract
                    .expect("parameter owner must be a command")
                    .path,
            ),
            parameter: Some(parameter),
            contract: None,
        }
    }

    pub fn command(&self) -> Option<&'static str> {
        self.contract.map(|spec| spec.path).or(self.parent)
    }

    pub fn controls<'a>(
        &self,
        bindings: impl Iterator<Item = &'a Binding>,
        matches: &clap::ArgMatches,
    ) -> Vec<&'static str> {
        let path = self.contract.expect("command binding").path;
        bindings
            .filter(|item| item.parent == Some(path))
            .filter(|item| {
                matches.value_source(item.parameter.unwrap())
                    == Some(clap::parser::ValueSource::CommandLine)
            })
            .map(|item| item.name)
            .collect()
    }
}
