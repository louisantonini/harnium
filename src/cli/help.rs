use super::Harness;
use crate::core::{Binding, Interface, Result, contract::Contract};
use std::collections::BTreeMap;

pub(super) const MAX_LINE_WIDTH: usize = 96;
const LEAF_WRAP_WIDTH: usize = 92;
const ARG_HELP_WRAP_WIDTH: usize = 58;

#[derive(Clone)]
pub(super) struct CommandEntry {
    pub(super) binding: &'static Binding,
    pub(super) spec: Contract,
    pub(super) tokens: Vec<&'static str>,
}

pub(super) struct ChildNode<'a> {
    pub(super) name: &'static str,
    pub(super) exact: Option<&'a CommandEntry>,
    pub(super) descendants: Vec<&'a CommandEntry>,
}

pub(super) fn all_commands(harness: &Harness) -> Vec<CommandEntry> {
    harness
        .interfaces
        .iter()
        .flat_map(|interface| {
            interface.bindings().filter_map(move |binding| {
                let spec = binding.contract?;
                Some(CommandEntry {
                    binding,
                    spec,
                    tokens: spec.path.split_whitespace().collect(),
                })
            })
        })
        .collect()
}

pub(super) fn command_description(usage: &str) -> &str {
    usage.split_once("  ").map_or(usage, |(_, desc)| desc).trim()
}

pub(super) fn immediate_children<'a>(
    commands: &'a [CommandEntry],
    prefix: &[&str],
) -> Vec<ChildNode<'a>> {
    let mut order: Vec<&'static str> = Vec::new();
    let mut nodes: BTreeMap<&'static str, ChildNode<'a>> = BTreeMap::new();

    for cmd in commands {
        if cmd.tokens.len() <= prefix.len() || !cmd.tokens.starts_with(prefix) {
            continue;
        }
        let name = cmd.tokens[prefix.len()];
        let node = nodes.entry(name).or_insert_with(|| {
            order.push(name);
            ChildNode {
                name,
                exact: None,
                descendants: Vec::new(),
            }
        });
        if cmd.tokens.len() == prefix.len() + 1 {
            node.exact = Some(cmd);
        } else {
            node.descendants.push(cmd);
        }
    }

    if prefix.is_empty() {
        order
            .into_iter()
            .filter_map(|name| nodes.remove(name))
            .collect()
    } else {
        nodes.into_values().collect()
    }
}

fn immediate_child_names(entries: &[&CommandEntry], depth: usize) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = entries
        .iter()
        .filter_map(|entry| entry.tokens.get(depth).copied())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

pub(super) fn child_names_at(commands: &[CommandEntry], prefix: &[&str]) -> Vec<&'static str> {
    immediate_children(commands, prefix)
        .into_iter()
        .map(|node| node.name)
        .collect()
}

fn count_noun(count: usize, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural}")
    }
}

pub(super) fn wrap_text(text: &str, indent: &str, width: usize) -> String {
    let mut lines = Vec::new();
    let max_body = width.saturating_sub(indent.len()).max(20);
    for paragraph in text.split('\n') {
        let trimmed = paragraph.trim();
        if trimmed.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        for word in trimmed.split_whitespace() {
            let word_len = word.chars().count();
            let curr_len = current.chars().count();
            if current.is_empty() {
                current.push_str(word);
            } else if curr_len + 1 + word_len <= max_body {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(format!("{indent}{current}"));
                current.clear();
                current.push_str(word);
            }
        }
        if !current.is_empty() {
            lines.push(format!("{indent}{current}"));
        }
    }
    lines.join("\n")
}

fn format_group_summary(total: usize, group_count: Option<usize>, sub_names: &[&str]) -> String {
    let cmds = count_noun(total, "command", "commands");
    let list = sub_names.join(", ");
    match group_count {
        Some(groups) => format!("({cmds}, {}: {list})", count_noun(groups, "group", "groups")),
        None => format!("({cmds}: {list})"),
    }
}

fn format_child_summary(node: &ChildNode<'_>, depth: usize) -> String {
    if let Some(cmd) = node.exact {
        let desc = command_description(cmd.binding.usage);
        if node.descendants.is_empty() {
            return desc.to_owned();
        }
        let subs = immediate_child_names(&node.descendants, depth + 1);
        let label = count_noun(subs.len(), "subcommand", "subcommands");
        return format!("(+{label}: {}) {desc}", subs.join(", "));
    }

    let total = node.descendants.len();
    let subs = immediate_child_names(&node.descendants, depth + 1);
    if total == 1 {
        let only = node.descendants[0];
        let rel = only.tokens[depth + 1..].join(" ");
        let desc = command_description(only.binding.usage);
        return format!("(1 command: {rel}) {desc}");
    }
    let groups = (subs.len() < total).then_some(subs.len());
    format_group_summary(total, groups, &subs)
}

fn format_row(name: &str, col_width: usize, body: &str, max_width: usize) -> String {
    if body.trim().is_empty() {
        return format!("  {name}");
    }
    let indent = " ".repeat(2 + col_width);
    let wrapped = wrap_text(body, &indent, max_width);
    let first_body = wrapped.strip_prefix(&indent).unwrap_or(&wrapped);
    format!("  {name:col_width$}{first_body}")
}

pub(super) fn version() -> Result<()> {
    println!("{} {} ({})", env!("CARGO_BIN_NAME"), env!("CARGO_PKG_VERSION"), harnium::REVISION);
    Ok(())
}

pub(super) fn root_help() -> Result<()> {
    println!("Usage: harnctl <HARNESS> [--trace[=PATH]] <COMMAND>");
    println!("       harnctl installations");
    println!("       harnctl completions <bash|zsh|fish>\n");
    println!("Harnesses:");
    let width = super::HARNESSES
        .iter()
        .map(|h| h.name.len())
        .max()
        .unwrap_or(0)
        .max("installations".len())
        + 2;
    for harness in super::HARNESSES {
        let count = all_commands(harness).len();
        let ifaces = harness.interfaces.len();
        println!(
            "  {:width$}{} ({} across {})",
            harness.name,
            harness.summary,
            count_noun(count, "command", "commands"),
            count_noun(ifaces, "interface", "interfaces"),
        );
    }
    println!("\nUtilities:");
    println!("  {:width$}List CLI candidates in PATH order as JSON", "installations");
    println!(
        "  {:width$}Generate shell completions (bash, zsh, fish)",
        "completions"
    );
    println!("\nOptions:");
    println!("  -h, --help     Print help");
    println!("  -V, --version  Print version");
    println!("\nRun `harnctl <HARNESS> --help` for harness interfaces and commands.");
    Ok(())
}

pub(super) fn completions_help() -> Result<()> {
    println!("Usage: harnctl completions <SHELL>\n");
    println!("Generate static shell completions for harnctl.\n");
    println!("Arguments:");
    println!("  <SHELL>  Target shell [possible values: bash, zsh, fish]\n");
    println!("Options:");
    println!("  -h, --help  Print help");
    Ok(())
}

pub(super) fn harness_help(harness: &Harness, prefix: &[&str]) -> Result<()> {
    let commands = all_commands(harness);
    let children = immediate_children(&commands, prefix);
    if children.is_empty() {
        return Err(super::diagnostics::unknown_command_or_group(harness, prefix, true).into());
    }

    if prefix.is_empty() {
        println!("Usage: harnctl {} [--trace[=PATH]] <COMMAND>\n", harness.name);
    } else {
        println!(
            "Usage: harnctl {} {} <COMMAND>\n",
            harness.name,
            prefix.join(" ")
        );
    }

    println!("Commands:");
    let col_width = children
        .iter()
        .map(|c| c.name.len())
        .max()
        .unwrap_or(0)
        .max(8)
        + 2;
    for child in &children {
        let summary = if prefix.is_empty()
            && let Some(interface) = harness.interfaces.iter().find(|i| i.accepts(child.name))
            && !interface.summary.is_empty()
        {
            interface.summary.to_owned()
        } else {
            format_child_summary(child, prefix.len())
        };
        println!(
            "{}",
            format_row(child.name, col_width, &summary, MAX_LINE_WIDTH)
        );
    }

    println!("\nOptions:");
    if prefix.is_empty() {
        println!("      --trace[=PATH]  Append JSON execution receipts to stderr or PATH");
        println!("  -h, --help          Print help");
        println!(
            "\nRun `harnctl {} <COMMAND> --help` for group or command details.",
            harness.name
        );
        if !harness.help.is_empty() {
            println!("\n{}", wrap_text(harness.help, "", MAX_LINE_WIDTH));
        }
    } else {
        println!("  -h, --help  Print help");
        println!(
            "\nRun `harnctl {} {} <COMMAND> --help` for group or command details.",
            harness.name,
            prefix.join(" ")
        );
    }
    Ok(())
}

pub(super) fn leaf_command(
    harness: &Harness,
    interface: &Interface,
    op: &Binding,
    spec: Contract,
) -> clap::Command {
    let commands = all_commands(harness);
    let prefix: Vec<&str> = spec.path.split_whitespace().collect();
    let children = immediate_children(&commands, &prefix);

    let full_bin = format!("harnctl {} {}", harness.name, spec.path);
    let about = wrap_text(command_description(op.usage), "", LEAF_WRAP_WIDTH);

    let mut parser = spec
        .parser_for(interface)
        .bin_name(&full_bin)
        .about(about)
        .mut_args(|arg| {
            if let Some(help) = arg.get_help() {
                let text = help.to_string();
                if !text.contains('\n') && text.chars().count() > ARG_HELP_WRAP_WIDTH {
                    return arg.help(wrap_text(&text, "", ARG_HELP_WRAP_WIDTH));
                }
            }
            arg
        });

    if !children.is_empty() {
        let col_width = children
            .iter()
            .map(|c| c.name.len())
            .max()
            .unwrap_or(0)
            .clamp(8, 24)
            + 2;
        let mut section = String::from("Subcommands:\n");
        for child in &children {
            let summary = format_child_summary(child, prefix.len());
            section.push_str(&format_row(child.name, col_width, &summary, LEAF_WRAP_WIDTH));
            section.push('\n');
        }
        section.push_str(&format!(
            "\nRun `{full_bin} <SUBCOMMAND> --help` for subcommand usage."
        ));
        parser = parser.after_help(section);
    }

    parser
}

#[cfg(test)]
mod tests {
    use super::super::HARNESSES;
    use super::format_group_summary;

    #[test]
    fn group_summary_uses_singular_and_plural_nouns() {
        assert_eq!(
            format_group_summary(2, Some(1), &["session"]),
            "(2 commands, 1 group: session)"
        );
        assert_eq!(
            format_group_summary(3, Some(2), &["inject-items", "settings"]),
            "(3 commands, 2 groups: inject-items, settings)"
        );
    }

    #[test]
    fn every_interface_has_concise_summary() {
        for harness in HARNESSES {
            for interface in harness.interfaces {
                let words = interface.summary.split_whitespace().count();
                assert!(
                    (4..=9).contains(&words),
                    "{} {} summary should be 4-9 words (got {words}): {:?}",
                    harness.name,
                    interface.name,
                    interface.summary
                );
            }
        }
    }
}
