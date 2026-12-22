use super::{NAME, inspector, native};
pub mod administration;
pub mod agents;
pub mod approval;
pub mod conversation;
pub mod discover;
pub mod launch;
pub mod mcp;
pub mod plugins;
pub mod print;
pub mod query;
pub mod session;
pub mod settings;
pub mod steer;
pub mod transcript;

pub(super) fn inspector_socket_arg() -> clap::Arg {
    crate::core::contract::option("socket", "PATH")
        .required(true)
        .help("Private Bun inspector Unix socket path (from `cli launch --inspect-socket` or `registry session discover --discover-inspector`)")
}

pub(super) fn inspector_target() -> Vec<clap::Arg> {
    vec![
        inspector_socket_arg(),
        crate::core::contract::option("instance", "ID")
            .help("Optional live instance ID (from `registry session discover`) to verify socket PID ownership"),
    ]
}

pub(super) fn valid_tool_name(name: &str, allow_pattern_chars: bool) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'_' | b'-')
                || (allow_pattern_chars && matches!(b, b':' | b'*'))
        })
}

pub(super) fn parse_tool_list(raw: &str) -> crate::core::Result<Option<Vec<&str>>> {
    if raw.is_empty() {
        return Ok(None);
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("invalid --tools".into());
    }
    let items: Vec<&str> = raw.split(',').collect();
    if items == ["default"] {
        return Ok(None);
    }
    let mut seen: Vec<&str> = Vec::with_capacity(items.len());
    for item in items {
        if item.eq_ignore_ascii_case("default") {
            return Err("conflicting --tools value".into());
        }
        if !valid_tool_name(item, false) {
            return Err("invalid --tools".into());
        }
        if seen.iter().any(|prev| prev.eq_ignore_ascii_case(item)) {
            return Err("duplicate tool in --tools".into());
        }
        seen.push(item);
    }
    Ok(Some(seen))
}

pub(super) fn split_tool_rules(raw: &str) -> crate::core::Result<Vec<&str>> {
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err("invalid --disallowed-tools".into());
    }
    let mut rules = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in raw.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return Err("invalid --disallowed-tools".into());
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                rules.push(&raw[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err("invalid --disallowed-tools".into());
    }
    rules.push(&raw[start..]);
    Ok(rules)
}
