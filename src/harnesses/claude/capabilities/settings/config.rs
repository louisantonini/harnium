use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};

pub(super) const OPERATION: Operation = Operation::new(
    "cli.auto-mode.config",
    "Read effective auto mode rules as JSON",
    "claude auto-mode config --help",
    &[Implementation::native(Target::Global(handle)).tested_on(
        "2.1.332",
        "tests/claude.py",
        "native CLI",
    )],
)
.bind(Contract::read(
    "cli auto-mode config",
    Vec::new,
    Shape::Object(&[]),
));

fn handle(args: &[String]) -> Result<Output> {
    if !args.is_empty() {
        return Err("expected no arguments".into());
    }
    crate::harnesses::claude::interfaces::native::json(&["auto-mode", "config"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_args() {
        for args in [
            vec!["--json".into()],
            vec!["--help".into()],
            vec!["extra".into()],
            vec!["".into()],
            vec!["a".into(), "b".into()],
        ] {
            assert!(
                crate::harnesses::claude::dispatch(&OPERATION, &args).is_err(),
                "expected error for args {args:?}"
            );
        }
    }
}
