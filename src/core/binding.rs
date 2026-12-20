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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mechanism {
    Internal,
    Command,
    Stdio,
    Stdin,
    UnixSocket,
    Filesystem,
    ProcessInspection,
    ProcessSignal,
    Library,
}

impl Mechanism {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::Command => "command",
            Self::Stdio => "stdio",
            Self::Stdin => "stdin",
            Self::UnixSocket => "unix-socket",
            Self::Filesystem => "filesystem",
            Self::ProcessInspection => "process-inspection",
            Self::ProcessSignal => "process-signal",
            Self::Library => "library",
        }
    }
}

pub struct Implementation {
    pub id: &'static str,
    pub mechanism: Mechanism,
    pub custom: bool,
    pub target: Target,
}

impl Implementation {
    pub const fn discovery(target: Target) -> Self {
        Self {
            id: "discovery",
            mechanism: Mechanism::Internal,
            custom: false,
            target,
        }
    }

    pub const fn cli(target: Target) -> Self {
        Self {
            id: "cli",
            mechanism: Mechanism::Command,
            custom: false,
            target,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Revision {
    Unchecked,
    ExactCli(&'static str),
    Package(&'static str),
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
            entries,
        }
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
        self.name
            == if prefix == "bindings" {
                "discovery"
            } else {
                prefix
            }
    }
}

pub struct Binding {
    /// Native members share the binding's harness, interface and ID.
    pub native_member: Option<&'static str>,
    pub name: &'static str,
    pub usage: &'static str,
    pub source: &'static str,
    pub contract: Option<Contract>,
    pub parameter: Option<&'static str>,
    pub implementation: &'static Implementation,
    pub parent: Option<&'static str>,
}

impl Binding {
    pub const fn new(
        name: &'static str,
        usage: &'static str,
        source: &'static str,
        implementation: &'static Implementation,
    ) -> Self {
        Self {
            implementation,
            name,
            usage,
            source,
            native_member: Some(name),
            contract: None,
            parameter: None,
            parent: None,
        }
    }

    pub fn namespace(&self) -> &'static str {
        match self.command().expect("missing command") {
            "bindings" => "discovery",
            path => path.split_once(' ').expect("missing interface prefix").0,
        }
    }

    pub const fn derived(mut self) -> Self {
        self.native_member = None;
        self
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
        source: &'static str,
    ) -> Self {
        Self {
            name,
            usage,
            source,
            implementation: self.implementation,
            parent: Some(
                self.contract
                    .expect("parameter owner must be a command")
                    .path,
            ),
            parameter: Some(parameter),
            native_member: Some(name),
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
