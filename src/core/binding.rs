use super::{Inputs, Target, contract::Contract};

pub struct Interface {
    pub name: &'static str,
    pub summary: &'static str,
    entries: &'static [&'static [Binding]],
}

impl Interface {
    pub const fn new(name: &'static str, entries: &'static [&'static [Binding]]) -> Self {
        Self {
            name,
            summary: "",
            entries,
        }
    }

    pub const fn about(mut self, summary: &'static str) -> Self {
        self.summary = summary;
        self
    }

    pub fn bindings(&self) -> impl Iterator<Item = &'static Binding> {
        self.entries
            .iter()
            .flat_map(|entries| entries.iter())
            .inspect(|op| {
                assert_eq!(op.namespace(), self.name, "misplaced binding {}", op.name);
            })
    }

    pub fn accepts(&self, prefix: &str) -> bool {
        self.name == prefix
    }
}

pub struct Binding {
    pub name: &'static str,
    pub usage: &'static str,
    pub contract: Option<Contract>,
    pub parameter: Option<&'static str>,
    pub(crate) target: &'static Target,
    pub parent: Option<&'static str>,
}

impl Binding {
    pub const fn new(name: &'static str, usage: &'static str, target: &'static Target) -> Self {
        Self {
            target,
            name,
            usage,
            contract: None,
            parameter: None,
            parent: None,
        }
    }

    pub fn needs_streams(&self) -> bool {
        matches!(self.target, Target::WithStreams(_))
    }

    pub(crate) fn check(&self, output: super::Output) -> super::Result<super::Output> {
        use super::{Output, contract::Response};
        match (self.contract.ok_or("missing contract")?.response, &output) {
            (Response::Json(shape), Output::Json(value)) if shape.accepts(value) => Ok(output),
            (Response::Stream(_), Output::Streamed) | (Response::Native(_), Output::Exec(_)) => {
                Ok(output)
            }
            _ => Err(format!("{} returned an unexpected response shape", self.name).into()),
        }
    }

    pub fn namespace(&self) -> &'static str {
        self.command()
            .unwrap()
            .split_once(' ')
            .expect("missing interface prefix")
            .0
    }

    pub const fn bind(mut self, contract: Contract) -> Self {
        self.contract = Some(contract);
        self
    }
    pub const fn input(
        &self,
        name: &'static str,
        parameter: &'static str,
        usage: &'static str,
    ) -> Self {
        Self {
            name,
            usage,
            target: self.target,
            parent: Some(
                self.contract
                    .expect("parameter owner must be a command")
                    .path,
            ),
            parameter: Some(parameter),
            contract: None,
        }
    }

    pub fn command(&self) -> Option<&'static str> {
        self.contract.map(|spec| spec.path).or(self.parent)
    }

    pub fn controls<'a>(
        &self,
        bindings: impl Iterator<Item = &'a Binding>,
        matches: &Inputs,
    ) -> Vec<&'static str> {
        let path = self.contract.expect("command binding").path;
        bindings
            .filter(|item| item.parent == Some(path))
            .filter(|item| matches.contains(item.parameter.unwrap()))
            .map(|item| item.name)
            .collect()
    }
}
