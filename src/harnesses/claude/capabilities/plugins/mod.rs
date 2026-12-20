mod available;
mod configure;
mod details;
mod list;
mod marketplaces;
mod prune;
mod tag;
mod validate;
use crate::core::Binding;

pub const OPERATIONS: &[Binding] = &[
    configure::OPERATION,
    details::OPERATION,
    list::OPERATION,
    available::OPERATION,
    prune::OPERATION,
    tag::OPERATION,
    validate::OPERATION,
    marketplaces::OPERATION,
];
