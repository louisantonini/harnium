use super::Result;
use serde_json::Value;
use std::{collections::BTreeMap, io, os::fd::BorrowedFd, process::Command};

pub enum Output {
    Json(Value),
    Streamed,
    Exec(Command),
}

pub struct Streams<'a> {
    pub supervisor: Option<&'a super::supervisor::Supervisor<'a>>,
    pub input: Option<BorrowedFd<'a>>,
    pub output: &'a mut dyn io::Write,
    pub event: &'a mut dyn FnMut(Value) -> io::Result<()>,
    pub disconnected: &'a dyn Fn() -> io::Result<bool>,
}

#[derive(Default, Debug, Clone)]
pub struct Inputs {
    pub values: BTreeMap<String, Vec<String>>,
    pub numbers: BTreeMap<String, usize>,
    pub flags: std::collections::BTreeSet<String>,
}

impl Inputs {
    pub fn text(&self, key: &str) -> Option<&String> {
        self.values.get(key)?.first()
    }

    pub fn many(&self, key: &str) -> Option<std::slice::Iter<'_, String>> {
        Some(self.values.get(key)?.iter())
    }

    pub fn pairs(&self, key: &str) -> impl Iterator<Item = std::slice::Iter<'_, String>> {
        self.values
            .get(key)
            .into_iter()
            .flat_map(|v| v.chunks(2).map(|p| p.iter()))
    }

    pub fn number(&self, key: &str) -> Option<&usize> {
        self.numbers.get(key)
    }

    pub fn enabled(&self, key: &str) -> bool {
        self.flags.contains(key)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.enabled(key) || self.values.contains_key(key) || self.numbers.contains_key(key)
    }
}

#[derive(Clone, Copy)]
pub enum Target {
    Call(fn(&Inputs) -> Result<Output>),
    WithStreams(fn(&Inputs, &mut Streams<'_>) -> Result<Output>),
    Session {
        include_stopped: bool,
        accepts: fn(&Value) -> bool,
        handle: fn(&str, Value) -> Result<Output>,
    },
    Socket(&'static str),
}
