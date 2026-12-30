mod launch;
pub mod permissions;
pub use launch::LaunchSpecification;
pub mod installations;
pub mod terminal;
mod history;
pub mod antigravity;
pub mod claude;
pub mod codex;
mod terminate;

use crate::core::{Binding, Inputs, Interface, Output, Result, Streams};

/// A dispatched operation can fail. A rejected invocation has no execution to report.
pub struct Execution {
    pub result: Result<Output>,
}

type Execute = fn(&Binding, &Inputs, &mut Streams<'_>) -> Result<Execution>;

pub struct Harness {
    pub name: &'static str,
    pub version_requirement: &'static str,
    pub summary: &'static str,
    pub help: &'static str,
    pub interfaces: &'static [Interface],
    execute: Execute,
}

pub const HARNESSES: &[Harness] = &[
    Harness {
        name: claude::NAME,
        version_requirement: claude::REQUIREMENT,
        summary: "Claude Code harness",
        help: claude::HELP,
        interfaces: claude::INTERFACES,
        execute: claude::execute,
    },
    Harness {
        name: codex::NAME,
        version_requirement: codex::TARGET,
        summary: "Codex CLI harness",
        help: codex::HELP,
        interfaces: codex::INTERFACES,
        execute: codex::execute,
    },
    Harness {
        name: antigravity::NAME,
        version_requirement: antigravity::TARGET,
        summary: "Antigravity CLI harness",
        help: antigravity::HELP,
        interfaces: antigravity::INTERFACES,
        execute: antigravity::execute,
    },
];

impl Harness {
    /// Check the installed native client against its launch requirement.
    pub fn compatible_version(&self) -> Result<String> {
        let version = match self.name {
            claude::NAME => claude::installed()?,
            codex::NAME => codex::installed()?,
            antigravity::NAME => antigravity::installed()?,
            _ => return Err("unknown harness".into()),
        };
        crate::compatibility::check(self.version_requirement, &version, "unsupported version")?;
        Ok(version)
    }

    pub fn execute(
        &self,
        binding: &Binding,
        inputs: &Inputs,
        streams: &mut Streams<'_>,
    ) -> Result<Execution> {
        let contract = binding.contract.ok_or("parameter requires its command")?;
        if !self
            .interfaces
            .iter()
            .flat_map(Interface::bindings)
            .any(|b| std::ptr::eq(b, binding))
        {
            return Err("binding does not belong to this harness".into());
        }
        contract.validate_inputs(inputs)?;
        let execution = (self.execute)(binding, inputs, streams)?;
        Ok(Execution {
            result: execution.result.and_then(|output| binding.check(output)),
        })
    }
}

#[cfg(test)]
mod contracts;
