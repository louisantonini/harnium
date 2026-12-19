use clap::{Arg, ArgAction, Command};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub enum Effect {
    Read,
    Launch,
    Attach,
    Stop,
}

#[derive(Clone, Copy)]
pub enum Response {
    Json(&'static str),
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
    pub const fn read(path: &'static str, args: fn() -> Vec<Arg>, shape: &'static str) -> Self {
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
        let inputs=parser.get_arguments().filter(|a|a.get_id()!="help").map(|a|{
            let arity=a.get_num_args().unwrap();
            let choices=a.get_possible_values().iter().map(|v|v.get_name().to_owned()).collect::<Vec<_>>();
            json!({"name":a.get_id().as_str(),"long":a.get_long(),"short":a.get_short(),"required":a.is_required_set(),
                "type":if arity.takes_values(){"string"}else{"boolean"},
                "values":a.get_value_names().unwrap_or_default().iter().map(|s|s.as_str()).collect::<Vec<_>>(),
                "min":arity.min_values(),"max":(arity.max_values()!=usize::MAX).then_some(arity.max_values()),
                "repeatable":matches!(a.get_action(),ArgAction::Append),"choices":choices,"after_separator":a.is_last_set()})
        }).collect::<Vec<_>>();
        let (mode, shape) = match self.response {
            Response::Json(s) => ("json", s),
            Response::Native(s) => ("handoff", s),
        };
        let effect = match self.effect {
            Effect::Read => "read",
            Effect::Launch => "launch",
            Effect::Attach => "attach",
            Effect::Stop => "stop",
        };
        json!({"command":self.path,"inputs":inputs,"effect":effect,"output":{"mode":mode,"shape":shape}})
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
