use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};

pub(super) const OPERATION: Operation = Operation::new(
    "cli.plugin.available",
    "List plugins available through marketplaces as JSON",
    "claude plugin list --help · --available",
    &[Implementation::native(Target::Global(handle)).tested_on(
        "2.1.332",
        "tests/claude.py",
        "native CLI",
    )],
)
.bind(Contract::read(
    "cli plugin available",
    Vec::new,
    Shape::Object(&[]),
));

fn handle(args: &[String]) -> Result<Output> {
    if !args.is_empty() {
        return Err("expected no arguments".into());
    }
    crate::harnesses::claude::interfaces::native::json(&["plugin", "list", "--available", "--json"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_args() {
        for args in [
            vec!["--available".into()],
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
