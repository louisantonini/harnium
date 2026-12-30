use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};

pub(super) const BINDING: Binding = Binding::new(
    "auto-mode.config",
    "Read effective auto mode rules as JSON",
    &Target::Call(handle),
)
.bind(Contract::read(
    "cli auto-mode config",
    Vec::new,
    Shape::Object(&[]),
));

fn handle(_matches: &crate::core::Inputs) -> Result<Output> {
    crate::harnesses::claude::interfaces::native::json(&["auto-mode", "config"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_args() {
        for args in [
            vec!["--json"],
            vec!["--help"],
            vec!["extra"],
            vec![""],
            vec!["a", "b"],
        ] {
            assert!(
                BINDING
                    .contract
                    .unwrap()
                    .parser()
                    .no_binary_name(true)
                    .try_get_matches_from(args.clone())
                    .is_err(),
                "expected error for args {args:?}"
            );
        }
    }
}
