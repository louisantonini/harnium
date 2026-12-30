use crate::core::{Interface, Result};
use clap::{Arg, Command};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{ErrorKind, Write as _};

#[derive(Clone, Copy, Eq, PartialEq)]
enum Shell {
    Bash,
    Zsh,
    Fish,
}

struct OptSpec {
    id: String,
    long: Option<String>,
    short: Option<char>,
    min_values: usize,
    choices: Vec<String>,
    help: String,
}

struct CmdSpec {
    options: Vec<OptSpec>,
}

struct Node {
    key: String,
    summary: String,
    command: Option<CmdSpec>,
    children: BTreeMap<String, Node>,
}

impl Node {
    fn new(key: String, summary: String) -> Self {
        Self {
            key,
            summary,
            command: None,
            children: BTreeMap::new(),
        }
    }

    fn leaf_count(&self) -> usize {
        let own = usize::from(self.command.is_some());
        let sub: usize = self.children.values().map(Node::leaf_count).sum();
        own + sub
    }

    fn fill_group_summaries(&mut self) {
        for child in self.children.values_mut() {
            child.fill_group_summaries();
        }
        if self.command.is_none() && self.summary.is_empty() {
            let count = self.leaf_count();
            self.summary = if count == 1 {
                "1 command".to_owned()
            } else {
                format!("{count} commands")
            };
        }
    }

    fn visit<'a>(&'a self, out: &mut Vec<&'a Node>) {
        out.push(self);
        for child in self.children.values() {
            child.visit(out);
        }
    }
}

pub(super) fn run(args: &[String]) -> Result<()> {
    let parser = Command::new("harnctl completions")
        .about("Generate static shell completions")
        .disable_version_flag(true)
        .arg(
            Arg::new("shell")
                .value_name("SHELL")
                .required(true)
                .value_parser(["bash", "zsh", "fish"]),
        );
    let matches = match parser.try_get_matches_from(
        std::iter::once("harnctl completions").chain(args.iter().map(String::as_str)),
    ) {
        Ok(m) => m,
        Err(e) if e.kind() == clap::error::ErrorKind::DisplayHelp => {
            print!("{e}");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    let shell = match matches.get_one::<String>("shell").map(String::as_str) {
        Some("bash") => Shell::Bash,
        Some("zsh") => Shell::Zsh,
        Some("fish") => Shell::Fish,
        _ => unreachable!("clap validated shell"),
    };
    let script = render(shell);
    let mut stdout = std::io::stdout().lock();
    if let Err(err) = stdout.write_all(script.as_bytes()) {
        if err.kind() == ErrorKind::BrokenPipe {
            return Ok(());
        }
        return Err(err.into());
    }
    if let Err(err) = stdout.flush() {
        if err.kind() == ErrorKind::BrokenPipe {
            return Ok(());
        }
        return Err(err.into());
    }
    Ok(())
}

fn render(shell: Shell) -> String {
    let roots = build_tree();
    match shell {
        Shell::Bash => render_bash(&roots),
        Shell::Zsh => render_zsh(&roots),
        Shell::Fish => render_fish(&roots),
    }
}

fn build_tree() -> Vec<Node> {
    super::HARNESSES
        .iter()
        .map(|harness| {
            let mut root = Node::new(harness.name.to_owned(), normalize(harness.summary));
            for interface in harness.interfaces {
                for op in interface.bindings() {
                    let Some(spec) = op.contract else { continue };
                    insert_command(&mut root, interface, op, spec);
                }
            }
            root.fill_group_summaries();
            root
        })
        .collect()
}

fn insert_command(
    root: &mut Node,
    interface: &Interface,
    op: &crate::core::Binding,
    spec: crate::core::contract::Contract,
) {
    let mut cur = root;
    for seg in spec.path.split_whitespace() {
        let next_key = format!("{}/{seg}", cur.key);
        cur = cur
            .children
            .entry(seg.to_owned())
            .or_insert_with(|| Node::new(next_key, String::new()));
    }
    cur.summary = normalize(
        op.usage
            .split_once("  ")
            .map_or(op.usage, |(_, description)| description),
    );
    let mut parser = spec.parser_for(interface);
    parser.build();
    let options = parser
        .get_arguments()
        .filter(|arg| !arg.is_hide_set())
        .filter(|arg| arg.get_long().is_some() || arg.get_short().is_some())
        .map(|arg| OptSpec {
            id: arg.get_id().as_str().to_owned(),
            long: arg.get_long().map(str::to_owned),
            short: arg.get_short(),
            min_values: arg.get_num_args().map_or(0, |r| r.min_values()),
            choices: arg
                .get_possible_values()
                .into_iter()
                .filter(|v| !v.is_hide_set())
                .map(|v| v.get_name().to_owned())
                .collect(),
            help: arg
                .get_help()
                .map(|h| normalize(&h.to_string()))
                .unwrap_or_default(),
        })
        .collect();
    cur.command = Some(CmdSpec { options });
}

fn normalize(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn quote_posix(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn quote_fish(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            _ => out.push(ch),
        }
    }
    out.push('\'');
    out
}

fn zsh_describe_entry(item: &str, desc: &str) -> String {
    let mut val = String::with_capacity(item.len() + desc.len() + 1);
    for ch in item.chars() {
        if ch == ':' {
            val.push_str("\\:");
        } else {
            val.push(ch);
        }
    }
    if !desc.is_empty() {
        val.push(':');
        val.push_str(desc);
    }
    quote_posix(&val)
}

fn flag_tokens(opt: &OptSpec) -> Vec<String> {
    let mut tokens = Vec::new();
    if let Some(short) = opt.short {
        tokens.push(format!("-{short}"));
    }
    if let Some(long) = &opt.long {
        tokens.push(format!("--{long}"));
    }
    tokens
}

fn all_nodes(roots: &[Node]) -> Vec<&Node> {
    let mut nodes = Vec::new();
    for root in roots {
        root.visit(&mut nodes);
    }
    nodes
}

fn render_bash(roots: &[Node]) -> String {
    let nodes = all_nodes(roots);
    let harness_list = roots
        .iter()
        .map(|r| r.key.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    let mut out = String::from("# bash completion for harnctl\n\n_harnctl_child() {\n    _reply=\"\"\n    case \"$1\" in\n");
    for node in &nodes {
        if node.children.is_empty() {
            continue;
        }
        let _ = writeln!(out, "        {})", quote_posix(&node.key));
        out.push_str("            case \"$2\" in\n");
        for (seg, child) in &node.children {
            let _ = writeln!(
                out,
                "                {}) _reply={}; return 0 ;;",
                quote_posix(seg),
                quote_posix(&child.key)
            );
        }
        out.push_str("            esac ;;\n");
    }
    out.push_str("    esac\n    return 1\n}\n\n_harnctl_opt() {\n    _arity=0\n    _choices=\"\"\n    case \"$1\" in\n");
    for node in &nodes {
        let Some(cmd) = &node.command else { continue };
        let value_opts: Vec<&OptSpec> = cmd
            .options
            .iter()
            .filter(|o| o.min_values > 0 || !o.choices.is_empty())
            .collect();
        if value_opts.is_empty() {
            continue;
        }
        let _ = writeln!(out, "        {})", quote_posix(&node.key));
        out.push_str("            case \"$2\" in\n");
        let mut plain_by_arity: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for opt in value_opts {
            let tokens = flag_tokens(opt);
            if tokens.is_empty() {
                continue;
            }
            if opt.choices.is_empty() {
                plain_by_arity.entry(opt.min_values).or_default().extend(tokens);
            } else {
                let pat = tokens.join("|");
                let choices = opt.choices.join(" ");
                let _ = writeln!(
                    out,
                    "                {pat}) _arity={}; _choices={} ;;",
                    opt.min_values,
                    quote_posix(&choices)
                );
            }
        }
        for (arity, tokens) in plain_by_arity {
            let pat = tokens.join("|");
            let _ = writeln!(out, "                {pat}) _arity={arity} ;;");
        }
        out.push_str("            esac ;;\n");
    }
    out.push_str("    esac\n}\n\n_harnctl_words() {\n    _words=\"\"\n    case \"$1:$2\" in\n");
    for node in &nodes {
        let child_words: Vec<&str> = node.children.keys().map(String::as_str).collect();
        let mut flag_words: Vec<String> = Vec::new();
        if let Some(cmd) = &node.command {
            for opt in &cmd.options {
                flag_words.extend(flag_tokens(opt));
            }
        } else {
            flag_words.push("-h".to_owned());
            flag_words.push("--help".to_owned());
        }
        let flags_str = flag_words.join(" ");
        if child_words.is_empty() {
            let _ = writeln!(
                out,
                "        {}:*) _words={} ;;",
                quote_posix(&node.key),
                quote_posix(&flags_str)
            );
        } else {
            let mut both = child_words;
            let both_flags = flags_str.clone();
            let mut all_words = Vec::with_capacity(both.len() + 1);
            all_words.extend(both.drain(..).map(str::to_owned));
            if !both_flags.is_empty() {
                all_words.push(both_flags);
            }
            let _ = writeln!(
                out,
                "        {}:1) _words={} ;;",
                quote_posix(&node.key),
                quote_posix(&all_words.join(" "))
            );
            let _ = writeln!(
                out,
                "        {}:0) _words={} ;;",
                quote_posix(&node.key),
                quote_posix(&flags_str)
            );
        }
    }
    let root_words = format!("{harness_list} installations completions -h --help -V --version");
    let _ = writeln!(
        out,
        r#"    esac
}}

_harnctl() {{
    local cur=""
    if [ "$COMP_CWORD" -ge 0 ] 2>/dev/null; then
        cur="${{COMP_WORDS[$COMP_CWORD]}}"
    fi
    COMPREPLY=()
    if [ "$COMP_CWORD" -eq 1 ]; then
        COMPREPLY=( $(compgen -W {} -- "$cur") )
        return 0
    fi
    local w1="${{COMP_WORDS[1]}}"
    if [ "$w1" = "completions" ]; then
        if [ "$COMP_CWORD" -eq 2 ]; then
            COMPREPLY=( $(compgen -W 'bash zsh fish -h --help' -- "$cur") )
        fi
        return 0
    fi
    local node=""
    case "$w1" in"#,
        quote_posix(&root_words)
    );
    for root in roots {
        let _ = writeln!(
            out,
            "        {}) node={} ;;",
            quote_posix(&root.key),
            quote_posix(&root.key)
        );
    }
    out.push_str(
        r#"        *) return 0 ;;
    esac
    local i=2
    local saw_trace=0
    if [ "$i" -lt "$COMP_CWORD" ]; then
        case "${COMP_WORDS[$i]}" in
            --trace)
                saw_trace=1
                i=$((i + 1))
                if [ "$i" -lt "$COMP_CWORD" ] && [[ "${COMP_WORDS[$i]}" == "=" ]]; then
                    if [ $((i + 1)) -eq "$COMP_CWORD" ]; then
                        local old_ifs="$IFS"
                        IFS=$'\n'
                        COMPREPLY=( $(compgen -f -- "$cur") )
                        IFS="$old_ifs"
                        return 0
                    fi
                    i=$((i + 2))
                fi
                ;;
            --trace=*)
                saw_trace=1
                i=$((i + 1))
                ;;
        esac
    fi
    if [ "$i" -eq "$COMP_CWORD" ]; then
        case "$cur" in
            --trace=*)
                local p="${cur#--trace=}"
                local old_ifs="$IFS"
                IFS=$'\n'
                COMPREPLY=( $(compgen -P '--trace=' -f -- "$p") )
                IFS="$old_ifs"
                return 0
                ;;
        esac
    fi
    local in_prefix=1
    local pending=0
    local eq_split=0
    local _reply=""
    local _arity=0
    local _choices=""
    local _val_choices=""
    while [ "$i" -lt "$COMP_CWORD" ]; do
        local w="${COMP_WORDS[$i]}"
        if [ "$pending" -gt 0 ]; then
            if [ "$eq_split" -eq 1 ] && [[ "$w" == "=" ]]; then
                eq_split=0
                i=$((i + 1))
                continue
            fi
            eq_split=0
            pending=$((pending - 1))
            if [ "$pending" -eq 0 ]; then
                _val_choices=""
            fi
            i=$((i + 1))
            continue
        fi
        if [[ "$w" == "--" ]]; then
            COMPREPLY=()
            return 0
        fi
        if [ "$in_prefix" -eq 1 ] && _harnctl_child "$node" "$w"; then
            node="$_reply"
            i=$((i + 1))
            continue
        fi
        in_prefix=0
        case "$w" in
            --*=*)
                _harnctl_opt "$node" "${w%%=*}"
                if [ "$_arity" -gt 1 ]; then
                    pending=$((_arity - 1))
                else
                    pending=0
                fi
                _val_choices=""
                eq_split=0
                ;;
            -*)
                _harnctl_opt "$node" "$w"
                pending=$_arity
                _val_choices="$_choices"
                eq_split=1
                ;;
            *)
                pending=0
                _val_choices=""
                eq_split=0
                ;;
        esac
        i=$((i + 1))
    done
    if [ "$pending" -gt 0 ]; then
        if [ "$eq_split" -eq 1 ] && [[ "$cur" == "=" ]]; then
            if [ -n "$_val_choices" ]; then
                COMPREPLY=( $(compgen -P '=' -W "$_val_choices" -- '') )
            fi
            return 0
        fi
        if [ -n "$_val_choices" ]; then
            COMPREPLY=( $(compgen -W "$_val_choices" -- "$cur") )
        fi
        return 0
    fi
    case "$cur" in
        --*=*)
            local opt="${cur%%=*}"
            local val="${cur#*=}"
            _harnctl_opt "$node" "$opt"
            if [ -n "$_choices" ]; then
                COMPREPLY=( $(compgen -P "${opt}=" -W "$_choices" -- "$val") )
            fi
            return 0
            ;;
    esac
    local _words=""
    _harnctl_words "$node" "$in_prefix"
    if [ "$saw_trace" -eq 0 ] && [[ "$node" != */* ]]; then
        _words="--trace $_words"
    fi
    COMPREPLY=( $(compgen -W "$_words" -- "$cur") )
    return 0
}

complete -F _harnctl harnctl
"#,
    );
    out
}

fn render_zsh(roots: &[Node]) -> String {
    let nodes = all_nodes(roots);
    let mut out = String::from("#compdef harnctl\n\n_harnctl_child() {\n    _reply=\"\"\n    case \"$1\" in\n");
    for node in &nodes {
        if node.children.is_empty() {
            continue;
        }
        let _ = writeln!(out, "        {})", quote_posix(&node.key));
        out.push_str("            case \"$2\" in\n");
        for (seg, child) in &node.children {
            let _ = writeln!(
                out,
                "                {}) _reply={}; return 0 ;;",
                quote_posix(seg),
                quote_posix(&child.key)
            );
        }
        out.push_str("            esac ;;\n");
    }
    out.push_str("    esac\n    return 1\n}\n\n_harnctl_opt() {\n    _arity=0\n    _choices=()\n    case \"$1\" in\n");
    for node in &nodes {
        let Some(cmd) = &node.command else { continue };
        let value_opts: Vec<&OptSpec> = cmd
            .options
            .iter()
            .filter(|o| o.min_values > 0 || !o.choices.is_empty())
            .collect();
        if value_opts.is_empty() {
            continue;
        }
        let _ = writeln!(out, "        {})", quote_posix(&node.key));
        out.push_str("            case \"$2\" in\n");
        let mut plain_by_arity: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for opt in value_opts {
            let tokens = flag_tokens(opt);
            if tokens.is_empty() {
                continue;
            }
            if opt.choices.is_empty() {
                plain_by_arity.entry(opt.min_values).or_default().extend(tokens);
            } else {
                let pat = tokens.join("|");
                let arr = opt
                    .choices
                    .iter()
                    .map(|c| quote_posix(c))
                    .collect::<Vec<_>>()
                    .join(" ");
                let _ = writeln!(
                    out,
                    "                {pat}) _arity={}; _choices=({arr}) ;;",
                    opt.min_values
                );
            }
        }
        for (arity, tokens) in plain_by_arity {
            let pat = tokens.join("|");
            let _ = writeln!(out, "                {pat}) _arity={arity} ;;");
        }
        out.push_str("            esac ;;\n");
    }
    out.push_str("    esac\n}\n\n_harnctl_node() {\n    local _ret=1\n    local -a _cmds _opts\n    case \"$1\" in\n");
    for node in &nodes {
        let _ = writeln!(out, "        {})", quote_posix(&node.key));
        if !node.children.is_empty() {
            let entries = node
                .children
                .iter()
                .map(|(seg, child)| zsh_describe_entry(seg, &child.summary))
                .collect::<Vec<_>>()
                .join(" ");
            let _ = writeln!(
                out,
                "            if [ \"$2\" -eq 1 ]; then\n                _cmds=({entries})\n                _describe -t commands 'subcommand' _cmds && _ret=0\n            fi"
            );
        }
        let mut entries = Vec::new();
        if let Some(cmd) = &node.command {
            for opt in &cmd.options {
                for tok in flag_tokens(opt) {
                    entries.push(zsh_describe_entry(&tok, &opt.help));
                }
            }
        } else {
            entries.push(zsh_describe_entry("-h", "Print help"));
            entries.push(zsh_describe_entry("--help", "Print help"));
        }
        let _ = writeln!(
            out,
            "            _opts=({})\n            if [ \"${{3:-0}}\" -eq 1 ]; then\n                _opts+=({})\n            fi\n            _describe -t options 'option' _opts && _ret=0 ;;",
            entries.join(" "),
            zsh_describe_entry("--trace", "Write execution trace to stderr or path")
        );
    }
    out.push_str("    esac\n    return $_ret\n}\n\n_harnctl() {\n    emulate -L zsh\n    if [ \"$CURRENT\" -eq 2 ]; then\n        local -a _root\n        _root=(");
    for root in roots {
        let _ = write!(out, "{} ", zsh_describe_entry(&root.key, &root.summary));
    }
    out.push_str("'installations:List CLI candidates' 'completions:Generate shell completions' '-h:Print help' '--help:Print help' '-V:Print version' '--version:Print version')\n        _describe -t commands 'harnctl' _root\n        return $?\n    fi\n    if [[ \"${words[2]}\" == \"completions\" ]]; then\n        if [ \"$CURRENT\" -eq 3 ]; then\n            local -a _shells\n            _shells=('bash:Generate Bash completions' 'zsh:Generate Zsh completions' 'fish:Generate Fish completions' '-h:Print help' '--help:Print help')\n            _describe -t shells 'shell' _shells\n            return $?\n        fi\n        return 0\n    fi\n    local node=\"\"\n    case \"${words[2]}\" in\n");
    for root in roots {
        let _ = writeln!(
            out,
            "        {}) node={} ;;",
            quote_posix(&root.key),
            quote_posix(&root.key)
        );
    }
    out.push_str(
        r#"        *) return 0 ;;
    esac
    local i=3
    local saw_trace=0
    if [ "$i" -lt "$CURRENT" ]; then
        case "${words[$i]}" in
            --trace|--trace=*) saw_trace=1; i=$((i + 1)) ;;
        esac
    fi
    if [ "$i" -eq "$CURRENT" ] && [[ "${words[$CURRENT]}" == --trace=* ]]; then
        compset -P '*=' && _files
        return $?
    fi
    local in_prefix=1
    local pending=0
    local _reply=""
    local _arity=0
    local -a _choices _val_choices
    _choices=()
    _val_choices=()
    while [ "$i" -lt "$CURRENT" ]; do
        local w="${words[$i]}"
        if [ "$pending" -gt 0 ]; then
            pending=$((pending - 1))
            if [ "$pending" -eq 0 ]; then
                _val_choices=()
            fi
            i=$((i + 1))
            continue
        fi
        if [[ "$w" == "--" ]]; then
            return 0
        fi
        if [ "$in_prefix" -eq 1 ] && _harnctl_child "$node" "$w"; then
            node="$_reply"
            i=$((i + 1))
            continue
        fi
        in_prefix=0
        case "$w" in
            --*=*)
                _harnctl_opt "$node" "${w%%=*}"
                if [ "$_arity" -gt 1 ]; then
                    pending=$((_arity - 1))
                else
                    pending=0
                fi
                _val_choices=()
                ;;
            -*)
                _harnctl_opt "$node" "$w"
                pending=$_arity
                _val_choices=("${_choices[@]}")
                ;;
            *)
                pending=0
                _val_choices=()
                ;;
        esac
        i=$((i + 1))
    done
    local cur="${words[$CURRENT]}"
    if [ "$pending" -gt 0 ]; then
        if [ "${#_val_choices[@]}" -gt 0 ]; then
            compadd -a -- _val_choices
            return $?
        fi
        return 0
    fi
    if [[ "$cur" == --*=* ]]; then
        _harnctl_opt "$node" "${cur%%=*}"
        if [ "${#_choices[@]}" -gt 0 ]; then
            compset -P '*=' && compadd -a -- _choices
            return $?
        fi
        return 0
    fi
    local allow_trace=0
    if [ "$saw_trace" -eq 0 ] && [[ "$node" != */* ]]; then
        allow_trace=1
    fi
    _harnctl_node "$node" "$in_prefix" "$allow_trace"
}

if [ "$funcstack[1]" = "_harnctl" ]; then
    _harnctl "$@"
else
    (( $+functions[compdef] )) && compdef _harnctl harnctl
fi
"#,
    );
    out
}

fn render_fish(roots: &[Node]) -> String {
    let nodes = all_nodes(roots);
    let mut out = String::from("# fish completion for harnctl\n\ncomplete -c harnctl -e\n\nfunction __harnctl_child\n    switch \"$argv[1]\"\n");
    for node in &nodes {
        if node.children.is_empty() {
            continue;
        }
        let _ = writeln!(out, "        case {}", quote_fish(&node.key));
        out.push_str("            switch \"$argv[2]\"\n");
        for (seg, child) in &node.children {
            let _ = writeln!(
                out,
                "                case {}\n                    echo {}",
                quote_fish(seg),
                quote_fish(&child.key)
            );
        }
        out.push_str("            end\n");
    }
    out.push_str("    end\nend\n\nfunction __harnctl_opt_info\n    switch \"$argv[1]\"\n");
    for node in &nodes {
        let Some(cmd) = &node.command else { continue };
        let value_opts: Vec<&OptSpec> = cmd
            .options
            .iter()
            .filter(|o| o.min_values > 0 || !o.choices.is_empty())
            .collect();
        if value_opts.is_empty() {
            continue;
        }
        let _ = writeln!(out, "        case {}", quote_fish(&node.key));
        out.push_str("            switch \"$argv[2]\"\n");
        for opt in value_opts {
            let tokens = flag_tokens(opt);
            if tokens.is_empty() {
                continue;
            }
            let pat = tokens
                .iter()
                .map(|t| quote_fish(t))
                .collect::<Vec<_>>()
                .join(" ");
            let id = if opt.choices.is_empty() {
                ""
            } else {
                opt.id.as_str()
            };
            let _ = writeln!(
                out,
                "                case {pat}\n                    echo '{}:{id}'",
                opt.min_values
            );
        }
        out.push_str("            end\n            return\n");
    }
    out.push_str("    end\n    echo '0:'\nend\n\nfunction __harnctl_ctx\n    set -l tokens (commandline -opc)\n    set -l n (count $tokens)\n    if test $n -le 1\n        echo root\n        return\n    end\n    if string match -q -- completions \"$tokens[2]\"\n        if test $n -eq 2\n            echo completions\n        else\n            echo none\n        end\n        return\n    end\n    set -l node ''\n    switch \"$tokens[2]\"\n");
    let harness_cases = roots
        .iter()
        .map(|r| quote_fish(&r.key))
        .collect::<Vec<_>>()
        .join(" ");
    let _ = writeln!(
        out,
        "        case {harness_cases}\n            set node \"$tokens[2]\""
    );
    out.push_str(
        r#"        case '*'
            echo none
            return
    end
    set -l i 3
    if test $i -le $n
        if string match -q -- '--trace' "$tokens[$i]"; or string match -q -- '--trace=*' "$tokens[$i]"
            set i (math $i + 1)
        end
    end
    set -l in_prefix 1
    set -l pending 0
    set -l val_flag ''
    while test $i -le $n
        set -l w "$tokens[$i]"
        if test $pending -gt 0
            set pending (math $pending - 1)
            if test $pending -eq 0
                set val_flag ''
            end
            set i (math $i + 1)
            continue
        end
        if string match -q -- '--' "$w"
            echo passthrough
            return
        end
        if test $in_prefix -eq 1
            set -l next (__harnctl_child "$node" "$w")
            if string length -q -- "$next"
                set node "$next"
                set i (math $i + 1)
                continue
            end
            set in_prefix 0
        end
        if string match -q -- '--*=*' "$w"
            set -l opt (string replace -r '=.*$' '' -- "$w")
            set -l info (__harnctl_opt_info "$node" "$opt")
            set -l parts (string split : -- "$info")
            if test "$parts[1]" -gt 1
                set pending (math $parts[1] - 1)
            else
                set pending 0
            end
            set val_flag ''
        else if string match -q -- '-*' "$w"
            set -l info (__harnctl_opt_info "$node" "$w")
            set -l parts (string split : -- "$info")
            set pending $parts[1]
            set val_flag "$parts[2]"
        else
            set pending 0
            set val_flag ''
        end
        set i (math $i + 1)
    end
    if test $pending -gt 0
        if string length -q -- "$val_flag"
            echo "val:$node:$val_flag"
        else
            echo 'val:any'
        end
    else if test $in_prefix -eq 1
        echo "cmd:$node"
    else
        echo "flags:$node"
    end
end

function __harnctl_ctx_is
    set -l ctx (__harnctl_ctx)
    contains -- $ctx $argv
end

function __harnctl_has_trace
    set -l tokens (commandline -opc)
    if test (count $tokens) -ge 3
        if string match -q -- '--trace' "$tokens[3]"; or string match -q -- '--trace=*' "$tokens[3]"
            return 0
        end
    end
    return 1
end

complete -c harnctl -f -n '__harnctl_ctx_is passthrough'
"#,
    );

    for root in roots {
        let _ = writeln!(
            out,
            "complete -c harnctl -f -n '__harnctl_ctx_is root' -a {} -d {}",
            quote_fish(&root.key),
            quote_fish(&root.summary)
        );
    }
    out.push_str("complete -c harnctl -f -n '__harnctl_ctx_is root' -a 'installations' -d 'List CLI candidates'\n");
    out.push_str("complete -c harnctl -f -n '__harnctl_ctx_is root' -a 'completions' -d 'Generate shell completions'\n");
    out.push_str("complete -c harnctl -f -n '__harnctl_ctx_is root' -s h -l help -d 'Print help'\n");
    out.push_str("complete -c harnctl -f -n '__harnctl_ctx_is root' -s V -l version -d 'Print version'\n");
    out.push_str("complete -c harnctl -f -n '__harnctl_ctx_is completions' -a 'bash' -d 'Generate Bash completions'\n");
    out.push_str("complete -c harnctl -f -n '__harnctl_ctx_is completions' -a 'zsh' -d 'Generate Zsh completions'\n");
    out.push_str("complete -c harnctl -f -n '__harnctl_ctx_is completions' -a 'fish' -d 'Generate Fish completions'\n");
    out.push_str("complete -c harnctl -f -n '__harnctl_ctx_is completions' -s h -l help -d 'Print help'\n");

    for node in &nodes {
        let cmd_ctx = format!("cmd:{}", node.key);
        let flags_ctx = format!("flags:{}", node.key);
        let cond_cmd = quote_fish(&format!("__harnctl_ctx_is {cmd_ctx}"));
        let cond_flags = quote_fish(&format!("__harnctl_ctx_is {cmd_ctx} {flags_ctx}"));
        for (seg, child) in &node.children {
            let _ = writeln!(
                out,
                "complete -c harnctl -f -n {cond_cmd} -a {} -d {}",
                quote_fish(seg),
                quote_fish(&child.summary)
            );
        }
        if !node.key.contains('/') {
            let cond_trace = quote_fish(&format!(
                "__harnctl_ctx_is {cmd_ctx} {flags_ctx}; and not __harnctl_has_trace"
            ));
            let _ = writeln!(
                out,
                "complete -c harnctl -f -n {cond_trace} -l trace -d 'Write execution trace to stderr or path'"
            );
        }
        if let Some(cmd) = &node.command {
            for opt in &cmd.options {
                let mut line = format!("complete -c harnctl -f -n {cond_flags}");
                if let Some(short) = opt.short {
                    let _ = write!(line, " -s {short}");
                }
                if let Some(long) = &opt.long {
                    let _ = write!(line, " -l {}", quote_fish(long));
                }
                if !opt.choices.is_empty() {
                    let choices = opt.choices.join(" ");
                    let _ = write!(line, " -x -a {}", quote_fish(&choices));
                    let val_ctx = quote_fish(&format!("__harnctl_ctx_is val:{}:{}", node.key, opt.id));
                    let _ = writeln!(
                        out,
                        "complete -c harnctl -f -n {val_ctx} -a {}",
                        quote_fish(&choices)
                    );
                } else if opt.min_values > 0 {
                    line.push_str(" -r");
                }
                if !opt.help.is_empty() {
                    let _ = write!(line, " -d {}", quote_fish(&opt.help));
                }
                out.push_str(&line);
                out.push('\n');
            }
        } else {
            let _ = writeln!(
                out,
                "complete -c harnctl -f -n {cond_flags} -s h -l help -d 'Print help'"
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_are_deterministic_and_non_empty() {
        for shell in [Shell::Bash, Shell::Zsh, Shell::Fish] {
            let first = render(shell);
            let second = render(shell);
            assert_eq!(first, second);
            assert!(!first.is_empty());
        }
    }

    #[test]
    fn quoting_handles_special_characters() {
        assert_eq!(quote_posix("a'b$c`d"), "'a'\\''b$c`d'");
        assert_eq!(quote_fish("a'b\\c$d"), "'a\\'b\\\\c$d'");
        assert_eq!(zsh_describe_entry("a:b", "c'd:e"), "'a\\:b:c'\\''d:e'");
    }
}
