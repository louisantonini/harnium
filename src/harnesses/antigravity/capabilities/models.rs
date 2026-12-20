use crate::core::{
    Implementation, Operation, Output, Result, Target,
    contract::{Contract, Effect, Response},
};
use std::process::Command;

pub const INVENTORY: &[Operation] = &[Operation::new(
    "models.list",
    "List available models",
    "agy 1.5.31 · agy models",
    &[Implementation::native(Target::Global(list_models))],
)
.bind(Contract {
    path: "cli model list",
    args: Vec::new,
    effect: Effect::Read,
    response: Response::Native("Antigravity streams and exit status"),
})];

pub(crate) fn model_list_command(args: &[String]) -> Result<Command> {
    if !args.is_empty() {
        return Err("model list takes no arguments".into());
    }
    let mut cmd = Command::new("agy");
    cmd.arg("models");
    Ok(cmd)
}

fn list_models(args: &[String]) -> Result<Output> {
    Ok(Output::Exec(model_list_command(args)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn builds_exact_agy_models_command_with_no_extra_args() {
        let cmd = model_list_command(&[]).expect("model list command");
        assert_eq!(cmd.get_program(), OsStr::new("agy"));
        let argv: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(argv, vec![OsStr::new("models")]);
    }

    #[test]
    fn rejects_unexpected_arguments() {
        for bad in [
            vec!["--json".to_owned()],
            vec!["--all".to_owned()],
            vec!["extra".to_owned()],
            vec!["--".to_owned()],
            vec!["".to_owned()],
        ] {
            let err = model_list_command(&bad).expect_err("expected error");
            assert!(err.to_string().contains("no arguments"), "got: {err}");
        }
    }

    #[test]
    fn operation_contract_is_readonly_native_handoff_and_unverified() {
        let op = &INVENTORY[0];
        assert_eq!(op.name, "models.list");
        assert!(op.implemented());
        assert!(op.implemented());
        assert_eq!(op.implementation.unwrap().id, "cli");
        assert!(!op.implementation.unwrap().custom);
        assert!(op.implementation.unwrap().tested.is_none());

        let spec = op.contract.expect("contract");
        assert_eq!(spec.path, "cli model list");
        assert!(matches!(spec.effect, Effect::Read));
        assert!(matches!(spec.response, Response::Native(_)));
        assert!((spec.args)().is_empty());
        spec.parser().debug_assert();
    }
}
