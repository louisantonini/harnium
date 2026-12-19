mod cli;
mod conversation {
    pub mod inspector;
    pub mod operations;
}
mod interactive {
    pub mod operations;
}
mod sdk {
    pub mod operations;
}
mod coverage;
mod lifecycle;
mod session;

use crate::{
    core::{Operation, Result},
    transports::process,
};

pub const NAME: &str = "claude";
const TARGET: &str = "2.1.332";
pub const HELP: &str = lifecycle::HELP;

fn native(args: &[&str]) -> Result<String> {
    process::capture(NAME, args)
}

pub const GROUPS: &[(&str, &[Operation])] = &[
    ("adapter", &[coverage::CAPABILITIES]),
    (
        "session",
        &[
            session::LIST,
            session::INSPECT,
            session::LOGS,
            session::ATTACH,
            session::STOP,
        ],
    ),
    ("launch", &[lifecycle::LAUNCH]),
    ("conversation", conversation::operations::OPERATIONS),
    ("sdk", sdk::operations::OPERATIONS),
    ("cli", cli::operations::OPERATIONS),
    ("lifecycle", lifecycle::operations::OPERATIONS),
    ("interactive", interactive::operations::OPERATIONS),
];

pub fn operations() -> impl Iterator<Item = &'static Operation> {
    GROUPS.iter().flat_map(|(_, ops)| ops.iter())
}

pub fn dispatch(op: &Operation, args: &[String]) -> Result<crate::core::Output> {
    use crate::core::Target;
    let mut rows = [None, None];
    let selected = op.select(|implementation| match implementation.target {
        Target::Session {
            accepts,
            include_stopped,
            ..
        } => {
            let row = &mut rows[usize::from(include_stopped)];
            if row.is_none() {
                *row = Some(session::one(args, include_stopped)?);
            }
            Ok(row.as_ref().is_some_and(accepts))
        }
        Target::Global(_) | Target::Socket(_) => Ok(true),
    })?;
    match selected.target {
        Target::Session {
            handle,
            include_stopped,
            ..
        } => handle(
            args,
            rows[usize::from(include_stopped)]
                .take()
                .ok_or("missing session")?,
        ),
        Target::Global(handle) | Target::Socket(handle) => handle(args),
    }
}
