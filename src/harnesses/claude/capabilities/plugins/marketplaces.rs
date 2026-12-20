use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};

pub(super) const OPERATION: Operation = Operation::new(
    "cli.plugin.marketplace.list",
    "List registered marketplaces as JSON",
    "claude plugin marketplace list --help",
    &[Implementation::native(Target::Global(handle)).tested_on(
        "2.1.332",
        "tests/claude.py",
        "native CLI",
    )],
)
.bind(Contract::read(
    "cli plugin marketplace list",
    Vec::new,
    Shape::Array(&Shape::Any),
));

fn handle(args: &[String]) -> Result<Output> {
    if !args.is_empty() {
        return Err("expected no arguments".into());
    }
    crate::harnesses::claude::interfaces::native::json(&["plugin", "marketplace", "list", "--json"])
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
