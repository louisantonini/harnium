use crate::core::{Operation, Output, Result};

pub(super) const OPERATION: Operation = Operation::new(
    "cli.plugin.marketplace.list",
    "List registered marketplaces as JSON",
    "claude plugin marketplace list --help",
    handle,
);

fn handle(args: &[String]) -> Result<Output> {
    if !args.is_empty() {
        return Err("expected no arguments".into());
    }
    super::native_json(&["plugin", "marketplace", "list", "--json"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_args() {
        let handler = OPERATION.handler.expect("handler should be set");
        for args in [
            vec!["--json".into()],
            vec!["--help".into()],
            vec!["extra".into()],
            vec!["".into()],
            vec!["a".into(), "b".into()],
        ] {
            assert!(handler(&args).is_err(), "expected error for args {args:?}");
        }
    }
}
