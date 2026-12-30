use super::Harness;
use crate::core::{
    Inputs, Interface, Result,
    contract::{Effect, Response},
};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Interactive handoff to harnctl. The caller supplies the session environment.
#[derive(Clone, PartialEq, Eq)]
pub struct LaunchSpecification {
    pub executable: PathBuf,
    pub directory: PathBuf,
    pub arguments: Vec<String>,
}

impl LaunchSpecification {
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command.current_dir(&self.directory).args(&self.arguments);
        command
    }
}

impl Harness {
    /// Validate arguments following `cli launch` without executing a program.
    /// Native compatibility, hook resolution and final handoff run inside the session.
    pub fn launch_specification(
        &self,
        harnctl: &Path,
        directory: &Path,
        args: &[String],
    ) -> Result<LaunchSpecification> {
        if !harnctl.is_absolute() || !directory.is_absolute() {
            return Err("launch requires absolute executable and directory paths".into());
        }
        if [harnctl, directory]
            .iter()
            .any(|path| path.as_os_str().as_encoded_bytes().contains(&0))
            || args.iter().any(|arg| arg.contains('\0'))
        {
            return Err("launch paths and arguments cannot contain NUL".into());
        }
        let contract = self
            .interfaces
            .iter()
            .flat_map(Interface::bindings)
            .filter_map(|binding| binding.contract)
            .find(|c| {
                c.path == "cli launch"
                    && matches!(c.effect, Effect::Launch)
                    && matches!(c.response, Response::Native(_))
            })
            .ok_or("no interactive launch binding")?;
        let inputs = Inputs::from(
            contract
                .parser()
                .no_binary_name(true)
                .try_get_matches_from(args)?,
        );
        contract.validate_inputs(&inputs)?;
        let mut arguments = vec![self.name.into(), "cli".into(), "launch".into()];
        arguments.extend_from_slice(args);
        Ok(LaunchSpecification {
            executable: harnctl.into(),
            directory: directory.into(),
            arguments,
        })
    }
}
