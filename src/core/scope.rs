use super::{Result, contract::{Contract, flag}};
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub struct Query {
    pub summary: bool,
    pub path: Vec<String>,
}

pub fn args() -> Vec<Arg> {
    vec![
        flag("summary").help("Emit a compact machine-readable command index"),
        Arg::new("path")
            .value_name("PATH")
            .num_args(1)
            .action(ArgAction::Append)
            .help("Command path prefix tokens to filter bindings"),
    ]
}

pub fn parse_matches(contract: Contract, raw_args: &[String]) -> Result<ArgMatches> {
    Ok(contract.parser().try_get_matches_from(
        std::iter::once(contract.path).chain(raw_args.iter().map(String::as_str)),
    )?)
}

pub fn query_from_matches(matches: &ArgMatches) -> Result<Query> {
    let summary = matches.get_flag("summary");
    let mut path = Vec::new();
    if let Some(tokens) = matches.get_many::<String>("path") {
        for token in tokens {
            if token.trim().is_empty() {
                return Err("invalid empty bindings path selector".into());
            }
            path.extend(token.split_whitespace().map(str::to_owned));
        }
    }
    Ok(Query { summary, path })
}

pub fn parse(contract: Contract, raw_args: &[String]) -> Result<Query> {
    let matches = parse_matches(contract, raw_args)?;
    query_from_matches(&matches)
}

pub fn apply(mut report: Value, query: &Query) -> Result<Value> {
    if query.summary {
        return summarize(&report, &query.path);
    }
    if query.path.is_empty() {
        return Ok(report);
    }
    scope_full(&mut report, &query.path)?;
    Ok(report)
}

fn matches_prefix(command: &str, prefix: &[String]) -> bool {
    if prefix.is_empty() {
        return true;
    }
    let mut tokens = command.split_whitespace();
    prefix
        .iter()
        .all(|expected| tokens.next() == Some(expected.as_str()))
}

fn scope_full(report: &mut Value, prefix: &[String]) -> Result<()> {
    let mut matched_commands = Map::new();
    if let Some(commands) = report.get("commands").and_then(Value::as_object) {
        for (cmd_path, binding_name) in commands {
            if matches_prefix(cmd_path, prefix) {
                matched_commands.insert(cmd_path.clone(), binding_name.clone());
            }
        }
    }
    if matched_commands.is_empty() {
        return Err(format!("unknown bindings path: {}", prefix.join(" ")).into());
    }

    let mut kept_interfaces = Map::new();
    let mut implemented = 0usize;
    let mut native = 0usize;
    let mut any_requires_instance = false;

    if let Some(interfaces) = report.get("interfaces").and_then(Value::as_object) {
        for (iface, bindings) in interfaces {
            let Some(bindings_obj) = bindings.as_object() else {
                continue;
            };
            let mut filtered = Map::new();
            for (name, entry) in bindings_obj {
                let Some(cmd_path) = entry.get("command").and_then(Value::as_str) else {
                    continue;
                };
                if !matches_prefix(cmd_path, prefix) {
                    continue;
                }
                implemented += 1;
                if entry.get("native_member").is_some_and(Value::is_string) {
                    native += 1;
                }
                if entry
                    .get("requires_instance")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    any_requires_instance = true;
                }
                filtered.insert(name.clone(), entry.clone());
            }
            if !filtered.is_empty() {
                kept_interfaces.insert(iface.clone(), Value::Object(filtered));
            }
        }
    }

    if let Some(compat) = report.get_mut("compatibility").and_then(Value::as_object_mut) {
        compat.retain(|iface, _| kept_interfaces.contains_key(iface));
    }

    let obj = report.as_object_mut().ok_or("invalid bindings report")?;
    obj.insert(
        "commands".to_owned(),
        Value::Object(matched_commands.clone()),
    );
    obj.insert("interfaces".to_owned(), Value::Object(kept_interfaces));
    obj.insert(
        "counts".to_owned(),
        json!({
            "commands": matched_commands.len(),
            "implemented": implemented,
            "native": native,
            "derived": implemented - native,
        }),
    );
    obj.remove("limits");
    if obj.get("instance_id").is_some_and(Value::is_null) && !any_requires_instance {
        obj.remove("instance_id");
    }
    Ok(())
}

fn summarize(report: &Value, prefix: &[String]) -> Result<Value> {
    let mut entries = Vec::new();
    if let Some(interfaces) = report.get("interfaces").and_then(Value::as_object) {
        for bindings in interfaces.values() {
            let Some(bindings_obj) = bindings.as_object() else {
                continue;
            };
            for (name, entry) in bindings_obj {
                let Some(contract) = entry.get("contract").and_then(Value::as_object) else {
                    continue;
                };
                let Some(cmd_path) = entry.get("command").and_then(Value::as_str) else {
                    continue;
                };
                if !matches_prefix(cmd_path, prefix) {
                    continue;
                }
                let usage = entry.get("usage").and_then(Value::as_str).unwrap_or("");
                let mut item = Map::new();
                item.insert("path".to_owned(), json!(cmd_path));
                item.insert(
                    "namespace".to_owned(),
                    entry.get("namespace").cloned().unwrap_or(Value::Null),
                );
                item.insert("binding".to_owned(), json!(name));
                item.insert(
                    "description".to_owned(),
                    json!(concise_description(usage)),
                );
                item.insert(
                    "effect".to_owned(),
                    contract.get("effect").cloned().unwrap_or(Value::Null),
                );
                item.insert(
                    "available".to_owned(),
                    entry.get("available").cloned().unwrap_or(Value::Null),
                );
                item.insert(
                    "requires_instance".to_owned(),
                    entry
                        .get("requires_instance")
                        .cloned()
                        .unwrap_or(json!(false)),
                );
                if let Some(reason) = entry
                    .get("implementation")
                    .and_then(|imp| imp.get("reason"))
                    .filter(|r| !r.is_null())
                {
                    item.insert("reason".to_owned(), reason.clone());
                }
                entries.push((cmd_path.to_owned(), Value::Object(item)));
            }
        }
    }

    if !prefix.is_empty() && entries.is_empty() {
        return Err(format!("unknown bindings path: {}", prefix.join(" ")).into());
    }

    entries.sort_by(|(a, _), (b, _)| a.cmp(b));
    let commands: Vec<Value> = entries.into_iter().map(|(_, v)| v).collect();

    let mut out = Map::new();
    out.insert(
        "harness".to_owned(),
        report.get("harness").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "installed_version".to_owned(),
        report
            .get("installed_version")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "reference_version".to_owned(),
        report
            .get("reference_version")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "version_match".to_owned(),
        report.get("version_match").cloned().unwrap_or(Value::Null),
    );
    if !prefix.is_empty() {
        out.insert("scope".to_owned(), json!(prefix));
    }
    if let Some(instance_id) = report.get("instance_id").filter(|v| !v.is_null()) {
        out.insert("instance_id".to_owned(), instance_id.clone());
    }
    out.insert("counts".to_owned(), json!({ "commands": commands.len() }));
    out.insert("commands".to_owned(), Value::Array(commands));
    Ok(Value::Object(out))
}

fn concise_description(usage: &str) -> String {
    let raw = usage.split_once("  ").map_or(usage, |(_, desc)| desc).trim();
    let first = raw
        .split_once(". ")
        .map_or(raw, |(sentence, _)| sentence)
        .trim()
        .trim_end_matches('.');
    let compact = if first.len() > 120 {
        let stripped = strip_long_parens(first);
        if stripped.is_empty() {
            first.to_owned()
        } else {
            stripped
        }
    } else {
        first.to_owned()
    };
    if compact.len() <= 140 {
        return compact;
    }
    let mut end = 137;
    while !compact.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &compact[..end];
    let cut = slice.rfind(' ').unwrap_or(end);
    format!("{}...", slice[..cut].trim_end())
}

fn strip_long_parens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    let mut buf = String::new();
    for ch in text.chars() {
        match ch {
            '(' => {
                if depth == 0 {
                    buf.clear();
                } else {
                    buf.push(ch);
                }
                depth += 1;
            }
            ')' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if buf.len() <= 24 {
                        out.push('(');
                        out.push_str(&buf);
                        out.push(')');
                    }
                    buf.clear();
                } else {
                    buf.push(ch);
                }
            }
            _ if depth > 0 => buf.push(ch),
            _ => out.push(ch),
        }
    }
    if depth > 0 {
        out.push('(');
        out.push_str(&buf);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_report() -> Value {
        json!({
            "harness": "test",
            "installed_version": "1.0.0",
            "reference_version": "1.0.0",
            "version_match": true,
            "compatibility": {
                "discovery": {"check": "none"},
                "cli": {"check": "none"},
                "app-server": {"check": "cli", "revision": "1.0.0"}
            },
            "commands": {
                "bindings": "bindings",
                "cli print": "cli.print",
                "cli print stream": "cli.print.stream",
                "app-server turn steer": "turn.steer"
            },
            "interfaces": {
                "discovery": {
                    "bindings": {
                        "namespace": "discovery",
                        "native_member": null,
                        "source": "s",
                        "usage": "Report bindings",
                        "contract": {"command": "bindings", "effect": "read", "inputs": [], "output": {"mode": "json", "schema": {}}},
                        "parameter": null,
                        "command": "bindings",
                        "implemented": true,
                        "available": true,
                        "requires_instance": false,
                        "implementation": {"id": "discovery", "mechanism": "internal", "custom": false, "observation": null, "requires_instance": false, "available": true, "reason": null}
                    }
                },
                "cli": {
                    "cli.print": {
                        "namespace": "cli",
                        "native_member": "cli.print",
                        "source": "s",
                        "usage": "PROMPT  Run prompt",
                        "contract": {"command": "cli print", "effect": "submit", "inputs": [], "output": {"mode": "json", "schema": {}}},
                        "parameter": null,
                        "command": "cli print",
                        "implemented": true,
                        "available": true,
                        "requires_instance": false,
                        "implementation": {"id": "cli", "mechanism": "command", "custom": false, "observation": null, "requires_instance": false, "available": true, "reason": null}
                    },
                    "cli.print.model": {
                        "namespace": "cli",
                        "native_member": "cli.print.model",
                        "source": "s",
                        "usage": "Select model",
                        "contract": null,
                        "parameter": "model",
                        "command": "cli print",
                        "implemented": true,
                        "available": true,
                        "requires_instance": false,
                        "implementation": {"id": "cli", "mechanism": "command", "custom": false, "observation": null, "requires_instance": false, "available": true, "reason": null}
                    },
                    "cli.print.stream": {
                        "namespace": "cli",
                        "native_member": "cli.print.stream",
                        "source": "s",
                        "usage": "Stream prompt events",
                        "contract": {"command": "cli print stream", "effect": "submit", "inputs": [], "output": {"mode": "ndjson", "schema": {}}},
                        "parameter": null,
                        "command": "cli print stream",
                        "implemented": true,
                        "available": true,
                        "requires_instance": false,
                        "implementation": {"id": "cli", "mechanism": "command", "custom": false, "observation": null, "requires_instance": false, "available": true, "reason": null}
                    }
                },
                "app-server": {
                    "turn.steer": {
                        "namespace": "app-server",
                        "native_member": null,
                        "source": "s",
                        "usage": "Append steering input",
                        "contract": {"command": "app-server turn steer", "effect": "submit", "inputs": [], "output": {"mode": "json", "schema": {}}},
                        "parameter": null,
                        "command": "app-server turn steer",
                        "implemented": true,
                        "available": null,
                        "requires_instance": true,
                        "implementation": {"id": "daemon", "mechanism": "unix-socket", "custom": false, "observation": null, "requires_instance": true, "available": null, "reason": "requires socket"}
                    }
                }
            },
            "counts": {"commands": 4, "implemented": 5, "native": 3, "derived": 2},
            "limits": ["Unrelated limit"],
            "instance_id": null
        })
    }

    #[test]
    fn unfiltered_returns_original_report_verbatim() {
        let original = sample_report();
        let out = apply(original.clone(), &Query::default()).unwrap();
        assert_eq!(out, original);
    }

    #[test]
    fn prefix_includes_parent_command_child_command_and_parameters_and_recounts() {
        let query = Query {
            summary: false,
            path: vec!["cli".into(), "print".into()],
        };
        let out = apply(sample_report(), &query).unwrap();
        assert_eq!(
            out["counts"],
            json!({"commands": 2, "implemented": 3, "native": 3, "derived": 0})
        );
        assert_eq!(
            out["compatibility"],
            json!({"cli": {"check": "none"}})
        );
        assert!(out["interfaces"]["cli"]["cli.print"].is_object());
        assert!(out["interfaces"]["cli"]["cli.print.model"].is_object());
        assert!(out["interfaces"]["cli"]["cli.print.stream"].is_object());
        assert!(out["interfaces"].get("app-server").is_none());
        assert!(out.get("limits").is_none());
        assert!(out.get("instance_id").is_none());
    }

    #[test]
    fn summary_is_compact_and_rejects_unknown_path() {
        let summary = apply(
            sample_report(),
            &Query {
                summary: true,
                path: vec!["app-server".into(), "turn".into()],
            },
        )
        .unwrap();
        assert_eq!(summary["counts"], json!({"commands": 1}));
        assert_eq!(summary["scope"], json!(["app-server", "turn"]));
        let entry = &summary["commands"][0];
        assert_eq!(entry["path"], "app-server turn steer");
        assert_eq!(entry["effect"], "submit");
        assert_eq!(entry["description"], "Append steering input");
        assert!(entry.get("contract").is_none());
        assert!(entry.get("inputs").is_none());

        assert!(apply(
            sample_report(),
            &Query {
                summary: false,
                path: vec!["cli".into(), "prin".into()],
            }
        )
        .is_err());
    }
}
