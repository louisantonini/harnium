use clap::{Arg, ArgAction, Command};
use serde_json::{Value, json};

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
    Native(&'static str),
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
    pub fn describe(self) -> Value {
        let mut parser = self.parser();
        parser.build();
        let inputs = parser
            .get_arguments()
            .filter(|a| a.get_id() != "help")
            .map(input_descriptor)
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

fn input_descriptor(arg: &Arg) -> Value {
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
    json!({
        "name":arg.get_id().as_str(), "long":arg.get_long(), "short":arg.get_short(),
        "required":arg.is_required_set(), "values":values,
        "type":if arity.takes_values(){"string"}else{"boolean"},
        "min":arity.min_values(), "max":(arity.max_values()!=usize::MAX).then_some(arity.max_values()),
        "repeatable":matches!(arg.get_action(),ArgAction::Append),
        "choices":choices, "after_separator":arg.is_last_set()
    })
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
