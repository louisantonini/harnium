mod available;
mod configure;
mod details;
mod list;
mod marketplaces;
mod prune;
mod tag;
mod validate;
use crate::core::Binding;

pub const BINDINGS: &[Binding] = &[
    configure::BINDING,
    details::BINDING,
    list::BINDING,
    available::BINDING,
    prune::BINDING,
    tag::BINDING,
    validate::BINDING,
    marketplaces::BINDING,
];
