use crate::core::contract::*;
use crate::core::{Binding, Output, Result, Target};

pub(super) const BINDING: Binding = Binding::new(
    "plugin.available",
    "List plugins available through marketplaces as JSON",
    &Target::Call(handle),
)
.bind(Contract::read(
    "cli plugin available",
    Vec::new,
    Shape::Object(&[]),
));

fn handle(_matches: &crate::core::Inputs) -> Result<Output> {
    crate::harnesses::claude::interfaces::native::json(&["plugin", "list", "--available", "--json"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_args() {
        for args in [
            vec!["--available"],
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
