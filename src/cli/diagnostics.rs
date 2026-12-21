use super::{
    Harness,
    help::{all_commands, child_names_at},
};
use std::collections::BTreeSet;

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (n, m) = (a.len(), b.len());
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut prev2 = vec![0usize; m + 1];
    let mut prev1: Vec<usize> = (0..=m).collect();
    let mut curr = vec![0usize; m + 1];
    for i in 1..=n {
        curr[0] = i;
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (prev1[j] + 1).min(curr[j - 1] + 1).min(prev1[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(prev2[j - 2] + 1);
            }
            curr[j] = best;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut curr);
    }
    prev1[m]
}

fn near_matches<'a>(
    query: &str,
    candidates: impl IntoIterator<Item = &'a str>,
    limit: usize,
) -> Vec<&'a str> {
    let q = query.to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let max_dist = match q.chars().count() {
        0..=2 => 1,
        3..=6 => 2,
        len => (len / 3).clamp(2, 4),
    };
    let mut unique = BTreeSet::new();
    let mut scored = Vec::new();
    for cand in candidates {
        if !unique.insert(cand) {
            continue;
        }
        let c = cand.to_ascii_lowercase();
        let dist = edit_distance(&q, &c);
        let is_prefix = q.chars().count() >= 3 && c.starts_with(&q);
        if dist <= max_dist || is_prefix {
            let rank = if is_prefix { 0 } else { 1 };
            scored.push((dist, rank, cand.len(), cand));
        }
    }
    scored.sort_unstable();
    scored.into_iter().take(limit).map(|(_, _, _, c)| c).collect()
}

fn format_suggestions(items: &[String]) -> String {
    items
        .iter()
        .map(|s| format!("'{s}'"))
        .collect::<Vec<_>>()
        .join(" or ")
}

pub(super) fn unknown_root_arg(arg: &str) -> String {
    if arg.starts_with('-') {
        let near = near_matches(arg, ["--help", "--version", "-h", "-V"], 2);
        if !near.is_empty() {
            let list: Vec<String> = near.into_iter().map(str::to_owned).collect();
            return format!(
                "unknown option '{arg}'; did you mean {}? See 'harnctl --help'",
                format_suggestions(&list)
            );
        }
        return format!("unknown option '{arg}', see 'harnctl --help'");
    }

    let mut roots: Vec<&str> = super::HARNESSES.iter().map(|h| h.name).collect();
    roots.push("completions");
    let near = near_matches(arg, roots.iter().copied(), 2);
    if !near.is_empty() {
        let list: Vec<String> = near.into_iter().map(str::to_owned).collect();
        return format!(
            "unknown harness '{arg}'; did you mean {}? See 'harnctl --help'",
            format_suggestions(&list)
        );
    }

    let mut route_examples = Vec::new();
    for harness in super::HARNESSES {
        for cmd in all_commands(harness) {
            if cmd.tokens.contains(&arg) {
                route_examples.push(format!("harnctl {} {}", harness.name, cmd.spec.path));
                break;
            }
        }
    }
    if !route_examples.is_empty() {
        return format!(
            "unknown harness '{arg}' (expected one of: {}; e.g. '{}'), see 'harnctl --help'",
            super::HARNESSES
                .iter()
                .map(|h| h.name)
                .collect::<Vec<_>>()
                .join(", "),
            route_examples[0]
        );
    }

    format!(
        "unknown harness '{arg}' (available: {}), see 'harnctl --help'",
        roots.join(", ")
    )
}

pub(super) fn unknown_harness_flag(harness: &Harness, flag: &str) -> String {
    if matches!(flag, "--version" | "-V") {
        return format!(
            "unknown option '{flag}' for harness '{}'; use 'harnctl --version' for version or 'harnctl {} --help'",
            harness.name, harness.name
        );
    }
    let name = flag.split('=').next().unwrap_or(flag);
    let near = near_matches(name, ["--help", "--trace", "-h"], 2);
    if !near.is_empty() {
        let list: Vec<String> = near.into_iter().map(str::to_owned).collect();
        return format!(
            "unknown option '{flag}' for harness '{}'; did you mean {}? See 'harnctl {} --help'",
            harness.name,
            format_suggestions(&list),
            harness.name
        );
    }
    format!(
        "unknown option '{flag}' for harness '{}', see 'harnctl {} --help'",
        harness.name, harness.name
    )
}

pub(super) fn incomplete_group(harness: &Harness, prefix: &[&str], children: &[&str]) -> String {
    let preview = if children.len() > 6 {
        format!("{}, ...", children[..6].join(", "))
    } else {
        children.join(", ")
    };
    let joined = prefix.join(" ");
    format!(
        "incomplete command '{joined}': missing subcommand (available: {preview}); see 'harnctl {} {joined} --help'",
        harness.name
    )
}

fn find_route_suggestions(
    commands: &[super::help::CommandEntry],
    query_tokens: &[&str],
) -> Vec<String> {
    if query_tokens.is_empty() {
        return Vec::new();
    }
    let mut exact_suffix = BTreeSet::new();
    let mut contains_seq = BTreeSet::new();
    for cmd in commands {
        if cmd.tokens.ends_with(query_tokens) {
            exact_suffix.insert(cmd.spec.path.to_owned());
        } else if let Some(pos) = cmd
            .tokens
            .windows(query_tokens.len())
            .position(|window| window == query_tokens)
        {
            contains_seq.insert(cmd.tokens[..pos + query_tokens.len()].join(" "));
        }
    }
    if !exact_suffix.is_empty() {
        return exact_suffix.into_iter().take(2).collect();
    }
    contains_seq.into_iter().take(2).collect()
}

pub(super) fn unknown_command_or_group(
    harness: &Harness,
    tokens: &[&str],
    is_help_request: bool,
) -> String {
    let commands = all_commands(harness);
    let mut depth = 0usize;
    while depth < tokens.len() && !tokens[depth].starts_with('-') {
        let children = child_names_at(&commands, &tokens[..depth]);
        if children.contains(&tokens[depth]) {
            depth += 1;
        } else {
            break;
        }
    }

    let valid_prefix = &tokens[..depth];
    let help_path = if valid_prefix.is_empty() {
        format!("harnctl {} --help", harness.name)
    } else {
        format!("harnctl {} {} --help", harness.name, valid_prefix.join(" "))
    };
    let label = if is_help_request {
        "unknown interface or command"
    } else {
        "unknown command"
    };
    let display_input = tokens.join(" ");

    if depth < tokens.len() && tokens[depth].starts_with('-') {
        let flag = tokens[depth];
        let candidates: &[&str] = if valid_prefix.is_empty() {
            &["--help", "--trace", "-h"]
        } else {
            &["--help", "-h"]
        };
        let near = near_matches(flag.split('=').next().unwrap_or(flag), candidates.iter().copied(), 2);
        if !near.is_empty() {
            let list: Vec<String> = near.into_iter().map(str::to_owned).collect();
            return format!(
                "{label} '{display_input}'; did you mean {}? See '{help_path}'",
                format_suggestions(&list)
            );
        }
        return format!("{label} '{display_input}'; see '{help_path}'");
    }

    if depth < tokens.len() {
        let bad_token = tokens[depth];
        let children = child_names_at(&commands, valid_prefix);
        let near = near_matches(bad_token, children.iter().copied(), 2);
        if !near.is_empty() {
            let suggestions: Vec<String> = near
                .into_iter()
                .map(|cand| {
                    if valid_prefix.is_empty() {
                        cand.to_owned()
                    } else {
                        format!("{} {cand}", valid_prefix.join(" "))
                    }
                })
                .collect();
            return format!(
                "{label} '{display_input}'; did you mean {}? See '{help_path}'",
                format_suggestions(&suggestions)
            );
        }
    }

    if valid_prefix.is_empty() {
        let non_flag: Vec<&str> = tokens
            .iter()
            .copied()
            .take_while(|t| !t.starts_with('-'))
            .collect();
        let routes = find_route_suggestions(&commands, &non_flag);
        if !routes.is_empty() {
            return format!(
                "{label} '{display_input}'; did you mean {}? See '{help_path}'",
                format_suggestions(&routes)
            );
        }
    }

    let available = child_names_at(&commands, valid_prefix);
    if !available.is_empty() && available.len() <= 6 {
        return format!(
            "{label} '{display_input}' (available: {}); see '{help_path}'",
            available.join(", ")
        );
    }

    format!("{label} '{display_input}'; see '{help_path}'")
}

pub(super) fn leaf_parse_error(
    harness: &Harness,
    spec_path: &str,
    parser: &clap::Command,
    child_names: &[&str],
    err: clap::Error,
) -> String {
    let help_path = format!("harnctl {} {spec_path} --help", harness.name);
    let base = err.to_string().trim_end().to_owned();
    if err.kind() != clap::error::ErrorKind::UnknownArgument {
        return format!("{base}\nSee '{help_path}'");
    }

    let mut extra = Vec::new();
    if let Some(invalid) = err
        .get(clap::error::ContextKind::InvalidArg)
        .map(ToString::to_string)
    {
        if !invalid.starts_with('-') && !child_names.is_empty() {
            let near = near_matches(&invalid, child_names.iter().copied(), 2);
            if !near.is_empty() {
                let list: Vec<String> = near.into_iter().map(str::to_owned).collect();
                extra.push(format!(
                    "  tip: did you mean subcommand {}?",
                    format_suggestions(&list)
                ));
            } else {
                extra.push(format!(
                    "  available subcommands: {}",
                    child_names.join(", ")
                ));
            }
        } else if invalid.starts_with('-') {
            let flag_part = invalid.split('=').next().unwrap_or(&invalid);
            let mut flags = Vec::new();
            for arg in parser.get_arguments() {
                if arg.get_id() == "help" {
                    continue;
                }
                if let Some(long) = arg.get_long() {
                    flags.push(format!("--{long}"));
                }
                if let Some(short) = arg.get_short() {
                    flags.push(format!("-{short}"));
                }
            }
            let near = near_matches(flag_part, flags.iter().map(String::as_str), 2);
            if !near.is_empty() {
                let list: Vec<String> = near.into_iter().map(str::to_owned).collect();
                extra.push(format!(
                    "  tip: did you mean {}?",
                    format_suggestions(&list)
                ));
            }
            if parser.get_arguments().any(|arg| arg.is_last_set()) {
                extra.push("  tip: pass native arguments after '--'".to_owned());
            }
        }
    }

    if extra.is_empty() {
        format!("{base}\nSee '{help_path}'")
    } else {
        format!("{base}\n{}\nSee '{help_path}'", extra.join("\n"))
    }
}
