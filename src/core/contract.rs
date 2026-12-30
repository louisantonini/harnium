use super::{Inputs, Interface, Result};
use clap::{Arg, ArgAction, Command, Id, builder::ArgExt};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::any::TypeId;
use std::collections::BTreeMap;
#[cfg(test)]
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub enum Effect {
    Read,
    Launch,
    Attach,
    Stop,
    Edit,
    Submit,
    Queue,
    Encode,
    Observe,
    Intercept,
}

#[derive(Clone, Copy)]
pub enum Response {
    Json(Shape),
    Stream(Shape),
    Native(#[cfg_attr(not(test), allow(dead_code))] &'static str),
}

#[derive(Clone, Copy)]
pub struct Contract {
    pub path: &'static str,
    pub args: fn() -> Vec<Arg>,
    pub effect: Effect,
    pub response: Response,
}

impl Contract {
    pub const fn read(path: &'static str, args: fn() -> Vec<Arg>, shape: Shape) -> Self {
        Self {
            path,
            args,
            effect: Effect::Read,
            response: Response::Json(shape),
        }
    }
    pub fn parser(self) -> Command {
        Command::new(self.path)
            .args((self.args)())
            .disable_version_flag(true)
    }

    pub fn parser_for(self, interface: &Interface) -> Command {
        let controls: Vec<_> = interface
            .bindings()
            .filter(|item| item.parent == Some(self.path))
            .filter_map(|item| Some((item.parameter?, item.usage)))
            .collect();
        if controls.is_empty() {
            return self.parser();
        }
        self.parser().mut_args(|arg| {
            if arg.get_help().is_none()
                && arg.get_long_help().is_none()
                && let Some((_, usage)) = controls.iter().find(|(param, _)| arg.get_id() == *param)
            {
                arg.help(usage)
            } else {
                arg
            }
        })
    }

    pub fn validate_inputs(self, inputs: &Inputs) -> Result<()> {
        let mut parser = self.parser();
        parser.build();
        let args: Vec<&Arg> = parser
            .get_arguments()
            .filter(|a| a.get_id() != "help")
            .collect();
        let by_id: BTreeMap<&str, &Arg> = args.iter().map(|&a| (a.get_id().as_str(), a)).collect();

        let lookup = |key: &str| -> Result<&Arg> {
            by_id
                .get(key)
                .copied()
                .ok_or_else(|| format!("unknown input '{key}' for '{}'", self.path).into())
        };

        for key in &inputs.flags {
            let arg = lookup(key)?;
            if arg.get_num_args().is_some_and(|a| a.takes_values()) {
                return Err(format!("input '{key}' expects a value, not a flag").into());
            }
        }

        for key in inputs.numbers.keys() {
            let arg = lookup(key)?;
            let arity = arg.get_num_args().unwrap();
            if !arity.takes_values() || arg.get_value_parser().type_id() != TypeId::of::<usize>() {
                return Err(format!("input '{key}' does not accept a number").into());
            }
        }

        for (key, vals) in &inputs.values {
            let arg = lookup(key)?;
            let arity = arg.get_num_args().unwrap();
            if !arity.takes_values() || arg.get_value_parser().type_id() == TypeId::of::<usize>() {
                return Err(format!("input '{key}' does not accept string values").into());
            }
            let (min, max, len) = (arity.min_values(), arity.max_values(), vals.len());
            let valid_len = if matches!(arg.get_action(), ArgAction::Append) {
                if min == max && min > 0 {
                    len > 0 && len.is_multiple_of(min)
                } else {
                    len >= min
                }
            } else {
                len >= min && len <= max
            };
            if !valid_len {
                return Err(format!("input '{key}' has invalid value count ({len})").into());
            }
            let possible = arg.get_possible_values();
            if !possible.is_empty() {
                for v in vals {
                    if !possible.iter().any(|p| p.get_name() == v.as_str()) {
                        return Err(format!("input '{key}' has invalid value '{v}'").into());
                    }
                }
            }
        }

        for &arg in &args {
            let id = arg.get_id().as_str();
            let present = inputs.contains(id);
            if present {
                for other in parser.get_arg_conflicts_with(arg) {
                    let other_id = other.get_id().as_str();
                    if other_id != "help" && other_id != id && inputs.contains(other_id) {
                        return Err(
                            format!("input '{id}' conflicts with '{other_id}' for '{}'", self.path)
                                .into(),
                        );
                    }
                }
            }
            let meta = arg.get::<ArgContractMeta>();
            if let Some(meta) = meta {
                if present {
                    for req in &meta.requires {
                        if !inputs.contains(req.as_str()) {
                            return Err(
                                format!("input '{id}' requires '{req}' for '{}'", self.path).into(),
                            );
                        }
                    }
                }
                let has_unless_any = !meta.required_unless_present_any.is_empty()
                    && meta
                        .required_unless_present_any
                        .iter()
                        .any(|other| inputs.contains(other.as_str()));
                let has_unless_all = !meta.required_unless_present_all.is_empty()
                    && meta
                        .required_unless_present_all
                        .iter()
                        .all(|other| inputs.contains(other.as_str()));
                let has_unless = !meta.required_unless_present_any.is_empty()
                    || !meta.required_unless_present_all.is_empty();
                if !present && (arg.is_required_set() || has_unless) && !has_unless_any && !has_unless_all {
                    return Err(
                        format!("missing required input '{id}' for '{}'", self.path).into(),
                    );
                }
            } else if !present && arg.is_required_set() {
                return Err(format!("missing required input '{id}' for '{}'", self.path).into());
            }
        }

        Ok(())
    }

    #[cfg(test)]
    pub fn describe(self) -> Value {
        self.describe_command(self.parser())
    }

#[cfg(test)]
    pub fn describe_for(self, interface: &Interface) -> Value {
        self.describe_command(self.parser_for(interface))
    }

#[cfg(test)]
    fn describe_command(self, mut parser: Command) -> Value {
        parser.build();
        let args: Vec<&Arg> = parser
            .get_arguments()
            .filter(|a| a.get_id() != "help")
            .collect();
        let mut conflicts: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for &arg in &args {
            let id = arg.get_id().as_str();
            for other in parser.get_arg_conflicts_with(arg) {
                let other_id = other.get_id().as_str();
                if other_id != "help" && other_id != id {
                    conflicts.entry(id).or_default().insert(other_id);
                    conflicts.entry(other_id).or_default().insert(id);
                }
            }
        }
        let inputs = args
            .into_iter()
            .map(|arg| input_descriptor(arg, conflicts.get(arg.get_id().as_str())))
            .collect::<Vec<_>>();
        let output = match self.response {
            Response::Stream(shape) => json!({"mode":"ndjson","schema":shape.schema()}),
            Response::Json(shape) => json!({"mode":"json","schema":shape.schema()}),
            Response::Native(format) => json!({"mode":"handoff","format":format}),
        };
        let effect = match self.effect {
            Effect::Edit => "edit",
            Effect::Submit => "submit",
            Effect::Queue => "queue",
            Effect::Encode => "encode",
            Effect::Observe => "observe",
            Effect::Intercept => "intercept",
            Effect::Read => "read",
            Effect::Launch => "launch",
            Effect::Attach => "attach",
            Effect::Stop => "stop",
        };
        json!({"command":self.path,"inputs":inputs,"effect":effect,"output":output})
    }
}
pub fn flag(name: &'static str) -> Arg {
    Arg::new(name).long(name).action(ArgAction::SetTrue)
}
pub fn option(name: &'static str, value: &'static str) -> Arg {
    Arg::new(name).long(name).value_name(value)
}
pub fn positional(name: &'static str) -> Arg {
    Arg::new(name).value_name(name).required(true)
}

#[derive(Clone, Debug, Default)]
struct ArgContractMeta {
    requires: Vec<Id>,
    required_unless_present_any: Vec<Id>,
    required_unless_present_all: Vec<Id>,
}

impl ArgExt for ArgContractMeta {}

/// Register argument dependency constraints on both Clap validation and contract metadata.
#[allow(dead_code)]
pub trait ArgContractExt: Sized {
    fn requires_arg(self, id: impl Into<Id>) -> Self;
    fn requires_all_args(self, ids: impl IntoIterator<Item = impl Into<Id>>) -> Self;
    fn required_unless_arg(self, id: impl Into<Id>) -> Self;
    fn required_unless_any_args(self, ids: impl IntoIterator<Item = impl Into<Id>>) -> Self;
    fn required_unless_all_args(self, ids: impl IntoIterator<Item = impl Into<Id>>) -> Self;
}

fn with_meta(arg: Arg, f: impl FnOnce(&mut ArgContractMeta)) -> Arg {
    let mut meta = arg.get::<ArgContractMeta>().cloned().unwrap_or_default();
    f(&mut meta);
    arg.add(meta)
}

fn push_unique(list: &mut Vec<Id>, id: Id) {
    if !list.contains(&id) {
        list.push(id);
    }
}

impl ArgContractExt for Arg {
    fn requires_arg(self, id: impl Into<Id>) -> Self {
        let id = id.into();
        with_meta(self.requires(id.clone()), |meta| push_unique(&mut meta.requires, id))
    }

    fn requires_all_args(self, ids: impl IntoIterator<Item = impl Into<Id>>) -> Self {
        let ids: Vec<Id> = ids.into_iter().map(Into::into).collect();
        let arg = self.requires_all(ids.iter().cloned());
        with_meta(arg, |meta| {
            for id in ids {
                push_unique(&mut meta.requires, id);
            }
        })
    }

    fn required_unless_arg(self, id: impl Into<Id>) -> Self {
        let id = id.into();
        with_meta(self.required_unless_present(id.clone()), |meta| {
            push_unique(&mut meta.required_unless_present_any, id);
        })
    }

    fn required_unless_any_args(self, ids: impl IntoIterator<Item = impl Into<Id>>) -> Self {
        let ids: Vec<Id> = ids.into_iter().map(Into::into).collect();
        let arg = self.required_unless_present_any(ids.iter().cloned());
        with_meta(arg, |meta| {
            for id in ids {
                push_unique(&mut meta.required_unless_present_any, id);
            }
        })
    }

    fn required_unless_all_args(self, ids: impl IntoIterator<Item = impl Into<Id>>) -> Self {
        let ids: Vec<Id> = ids.into_iter().map(Into::into).collect();
        let arg = self.required_unless_present_all(ids.iter().cloned());
        with_meta(arg, |meta| {
            for id in ids {
                push_unique(&mut meta.required_unless_present_all, id);
            }
        })
    }
}

#[cfg(test)]
fn input_descriptor(arg: &Arg, conflicts: Option<&BTreeSet<&str>>) -> Value {
    let arity = arg.get_num_args().unwrap();
    let choices = arg
        .get_possible_values()
        .iter()
        .map(|v| v.get_name().to_owned())
        .collect::<Vec<_>>();
    let values = arg
        .get_value_names()
        .unwrap_or_default()
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>();
    let mut map = match json!({
        "name": arg.get_id().as_str(),
        "long": arg.get_long(),
        "short": arg.get_short(),
        "description": arg.get_help().map(ToString::to_string),
        "required": arg.is_required_set(),
        "values": values,
        "type": if arity.takes_values() { "string" } else { "boolean" },
        "min": arity.min_values(),
        "max": (arity.max_values() != usize::MAX).then_some(arity.max_values()),
        "repeatable": matches!(arg.get_action(), ArgAction::Append),
        "choices": choices,
        "after_separator": arg.is_last_set()
    }) {
        Value::Object(map) => map,
        _ => unreachable!(),
    };
    if let Some(conflicts) = conflicts.filter(|c| !c.is_empty()) {
        map.insert("conflicts".into(), json!(conflicts));
    }
    if let Some(meta) = arg.get::<ArgContractMeta>() {
        if !meta.requires.is_empty() {
            map.insert(
                "requires".into(),
                json!(meta.requires.iter().map(Id::as_str).collect::<Vec<_>>()),
            );
        }
        if !meta.required_unless_present_any.is_empty() {
            map.insert(
                "required_unless_present_any".into(),
                json!(
                    meta.required_unless_present_any
                        .iter()
                        .map(Id::as_str)
                        .collect::<Vec<_>>()
                ),
            );
        }
        if !meta.required_unless_present_all.is_empty() {
            map.insert(
                "required_unless_present_all".into(),
                json!(
                    meta.required_unless_present_all
                        .iter()
                        .map(Id::as_str)
                        .collect::<Vec<_>>()
                ),
            );
        }
    }
    Value::Object(map)
}

#[derive(Clone, Copy)]
pub enum Shape {
    Any,
    String,
    Integer,
    Boolean,
    Array(&'static Shape),
    Object(&'static [(&'static str, Shape)]),
    Nullable(&'static Shape),
}
impl Shape {
#[cfg(test)]
    fn schema(self) -> Value {
        match self {
            Self::Any => json!({}),
            Self::String => json!({"type":"string"}),
            Self::Integer => json!({"type":"integer"}),
            Self::Boolean => json!({"type":"boolean"}),
            Self::Array(item) => json!({"type":"array","items":item.schema()}),
            Self::Object(fields) => {
                let properties = fields
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.schema()))
                    .collect::<serde_json::Map<_, _>>();
                let required = fields.iter().map(|(key, _)| *key).collect::<Vec<_>>();
                json!({"type":"object","properties":properties,"required":required})
            }
            Self::Nullable(inner) => json!({"anyOf":[inner.schema(),{"type":"null"}]}),
        }
    }

    pub fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Any => true,
            Self::String => value.is_string(),
            Self::Integer => value.is_i64() || value.is_u64(),
            Self::Boolean => value.is_boolean(),
            Self::Array(item) => value
                .as_array()
                .is_some_and(|items| items.iter().all(|v| item.accepts(v))),
            Self::Object(fields) => {
                value.is_object()
                    && fields
                        .iter()
                        .all(|(key, shape)| value.get(*key).is_some_and(|v| shape.accepts(v)))
            }
            Self::Nullable(inner) => value.is_null() || inner.accepts(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Binding, Target};

    const TEST_IMPL: Target = Target::Call(|_| unreachable!());

    const fn test_contract(args: fn() -> Vec<Arg>) -> Contract {
        Contract {
            path: "test cmd",
            args,
            effect: Effect::Read,
            response: Response::Json(Shape::Any),
        }
    }

    #[test]
    fn parser_for_overlays_parameter_usage_and_preserves_contextual_help() {
        fn args() -> Vec<Arg> {
            vec![
                option("explicit", "V").help("Contextual help"),
                option("long-only", "V").long_help("Contextual long help"),
                option("derived", "V"),
                option("plain", "V"),
            ]
        }
        const SPEC: Contract = test_contract(args);
        const CMD: Binding = Binding::new("test.cmd", "Test command", &TEST_IMPL).bind(SPEC);
        const PARAM_EXPLICIT: Binding =
            CMD.input("test.explicit", "explicit", "Generic binding help");
        const PARAM_LONG: Binding = CMD.input(
            "test.long",
            "long-only",
            "Generic long binding help",
        );
        const PARAM_DERIVED: Binding =
            CMD.input("test.derived", "derived", "Binding help for derived");
        const ENTRIES: &[&[Binding]] = &[&[CMD, PARAM_EXPLICIT, PARAM_LONG, PARAM_DERIVED]];
        const IFACE: Interface = Interface::new("test", ENTRIES);

        let cmd = SPEC.parser_for(&IFACE);
        let non_help: Vec<_> = cmd
            .get_arguments()
            .filter(|a| a.get_id() != "help")
            .collect();
        let names: Vec<_> = non_help.iter().map(|a| a.get_id().as_str()).collect();
        assert_eq!(names, vec!["explicit", "long-only", "derived", "plain"]);
        assert_eq!(
            non_help[0].get_help().map(ToString::to_string).as_deref(),
            Some("Contextual help")
        );
        assert!(non_help[1].get_help().is_none());
        assert_eq!(
            non_help[1]
                .get_long_help()
                .map(ToString::to_string)
                .as_deref(),
            Some("Contextual long help")
        );
        assert_eq!(
            non_help[2].get_help().map(ToString::to_string).as_deref(),
            Some("Binding help for derived")
        );
        assert!(non_help[3].get_help().is_none());

        let desc = SPEC.describe_for(&IFACE);
        let inputs = desc["inputs"].as_array().unwrap();
        assert_eq!(inputs[0]["description"], "Contextual help");
        assert_eq!(inputs[1]["description"], Value::Null);
        assert_eq!(inputs[2]["description"], "Binding help for derived");
        assert_eq!(inputs[3]["description"], Value::Null);
    }

    #[test]
    fn describe_includes_symmetric_conflicts_without_duplicates_and_omits_when_absent() {
        fn args() -> Vec<Arg> {
            vec![
                flag("a").conflicts_with("b"),
                flag("b"),
                flag("c").conflicts_with("d"),
                flag("d").conflicts_with("c"),
                flag("e"),
            ]
        }
        let desc = test_contract(args).describe();
        let inputs = desc["inputs"].as_array().unwrap();
        assert_eq!(inputs[0]["conflicts"], json!(["b"]));
        assert_eq!(inputs[1]["conflicts"], json!(["a"]));
        assert_eq!(inputs[2]["conflicts"], json!(["d"]));
        assert_eq!(inputs[3]["conflicts"], json!(["c"]));
        let plain = inputs[4].as_object().unwrap();
        for absent in [
            "conflicts",
            "requires",
            "required_unless_present_any",
            "required_unless_present_all",
        ] {
            assert!(!plain.contains_key(absent), "unexpected {absent}");
        }
    }

    #[test]
    fn arg_contract_ext_enforces_clap_rules_and_emits_descriptor_metadata() {
        fn args() -> Vec<Arg> {
            vec![
                flag("base"),
                flag("alt"),
                flag("single-req").requires_arg("base"),
                flag("multi-req")
                    .requires_all_args(["base", "alt"])
                    .requires_arg("base"),
                option("one", "V").required_unless_arg("two"),
                option("two", "V").required_unless_any_args(["one", "alt"]),
                option("three", "V").required_unless_all_args(["base", "alt"]),
            ]
        }
        let spec = test_contract(args);
        spec.parser().debug_assert();

        assert!(spec.parser().try_get_matches_from(["test cmd", "--single-req"]).is_err());
        assert!(
            spec.parser()
                .try_get_matches_from(["test cmd", "--single-req", "--base", "--one", "x", "--three", "y"])
                .is_ok()
        );
        assert!(
            spec.parser()
                .try_get_matches_from(["test cmd", "--base", "--alt"])
                .is_err()
        );
        assert!(
            spec.parser()
                .try_get_matches_from(["test cmd", "--base", "--alt", "--one", "x"])
                .is_ok()
        );

        let desc = spec.describe();
        let inputs = desc["inputs"].as_array().unwrap();
        let by_name = |name: &str| {
            inputs
                .iter()
                .find(|v| v["name"] == name)
                .unwrap()
                .as_object()
                .unwrap()
        };
        assert!(!by_name("base").contains_key("requires"));
        assert_eq!(by_name("single-req")["requires"], json!(["base"]));
        assert_eq!(by_name("multi-req")["requires"], json!(["base", "alt"]));
        assert_eq!(
            by_name("one")["required_unless_present_any"],
            json!(["two"])
        );
        assert_eq!(
            by_name("two")["required_unless_present_any"],
            json!(["one", "alt"])
        );
        assert_eq!(
            by_name("three")["required_unless_present_all"],
            json!(["base", "alt"])
        );
    }

    #[test]
    fn validate_inputs_checks_types_cardinality_choices_and_constraints() {
        fn args() -> Vec<Arg> {
            vec![
                positional("target"),
                flag("verbose").conflicts_with("quiet"),
                flag("quiet"),
                option("count", "N").value_parser(clap::value_parser!(usize)),
                option("mode", "M").value_parser(["fast", "slow"]),
                option("opt", "V").num_args(0..=1),
                option("pair", "KV")
                    .num_args(2)
                    .value_names(["K", "V"])
                    .action(ArgAction::Append),
                flag("extra").requires_arg("mode"),
                option("a", "V").required_unless_arg("b"),
                option("b", "V").required_unless_all_args(["verbose", "extra"]),
                Arg::new("native").last(true).num_args(0..),
            ]
        }
        let spec = test_contract(args);
        let base = || {
            let mut inputs = Inputs::default();
            inputs.values.insert("target".into(), vec!["t".into()]);
            inputs.values.insert("a".into(), vec!["1".into()]);
            inputs.values.insert("b".into(), vec!["2".into()]);
            inputs
        };

        // Valid baseline
        assert!(spec.validate_inputs(&base()).is_ok());

        // Unknown input
        let mut inp = base();
        inp.flags.insert("unknown".into());
        assert!(spec.validate_inputs(&inp).is_err());

        // Wrong types
        let mut inp = base();
        inp.flags.insert("mode".into());
        assert!(spec.validate_inputs(&inp).is_err());

        let mut inp = base();
        inp.numbers.insert("mode".into(), 1);
        assert!(spec.validate_inputs(&inp).is_err());

        let mut inp = base();
        inp.values.insert("count".into(), vec!["3".into()]);
        assert!(spec.validate_inputs(&inp).is_err());

        let mut inp = base();
        inp.numbers.insert("count".into(), 3);
        assert!(spec.validate_inputs(&inp).is_ok());

        let mut inp = base();
        inp.values.insert("verbose".into(), vec!["true".into()]);
        assert!(spec.validate_inputs(&inp).is_err());

        // Cardinality: fixed pairs on Append, num_args(0..=1), trailing 0..
        let mut inp = base();
        inp.values.insert("pair".into(), vec!["k1".into(), "v1".into(), "k2".into()]);
        assert!(spec.validate_inputs(&inp).is_err());

        let mut inp = base();
        inp.values.insert("pair".into(), vec!["k1".into(), "v1".into(), "k2".into(), "v2".into()]);
        assert!(spec.validate_inputs(&inp).is_ok());

        let mut inp = base();
        inp.values.insert("opt".into(), vec![]);
        inp.values.insert("native".into(), vec!["--raw".into(), "x".into()]);
        assert!(spec.validate_inputs(&inp).is_ok());

        let mut inp = base();
        inp.values.insert("opt".into(), vec!["1".into(), "2".into()]);
        assert!(spec.validate_inputs(&inp).is_err());

        // possible_values
        let mut inp = base();
        inp.values.insert("mode".into(), vec!["turbo".into()]);
        assert!(spec.validate_inputs(&inp).is_err());

        let mut inp = base();
        inp.values.insert("mode".into(), vec!["fast".into()]);
        assert!(spec.validate_inputs(&inp).is_ok());

        // Conflicts
        let mut inp = base();
        inp.flags.insert("verbose".into());
        inp.flags.insert("quiet".into());
        assert!(spec.validate_inputs(&inp).is_err());

        // Requires
        let mut inp = base();
        inp.flags.insert("extra".into());
        assert!(spec.validate_inputs(&inp).is_err());

        inp.values.insert("mode".into(), vec!["slow".into()]);
        assert!(spec.validate_inputs(&inp).is_ok());

        // Required & required-unless
        let mut inp = base();
        inp.values.remove("target");
        assert!(spec.validate_inputs(&inp).is_err());

        let mut inp = base();
        inp.values.remove("a");
        assert!(spec.validate_inputs(&inp).is_ok()); // b satisfies a's required_unless_arg

        let mut inp = base();
        inp.values.remove("b");
        assert!(spec.validate_inputs(&inp).is_err());
        inp.flags.insert("verbose".into());
        inp.flags.insert("extra".into());
        inp.values.insert("mode".into(), vec!["fast".into()]);
        assert!(spec.validate_inputs(&inp).is_ok()); // verbose + extra satisfy b's required_unless_all_args
    }
}
