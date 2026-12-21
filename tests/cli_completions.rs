use std::io::Write as _;
use std::process::{Command, Output, Stdio};

fn harnctl() -> Command {
    Command::new(env!("CARGO_BIN_EXE_harnctl"))
}

fn generate(shell: &str) -> String {
    let out = harnctl()
        .args(["completions", shell])
        .output()
        .expect("run harnctl completions");
    assert!(
        out.status.success(),
        "harnctl completions {shell} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stderr.is_empty(),
        "unexpected stderr for {shell}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("utf-8 completion output");
    assert!(!text.is_empty(), "empty completion output for {shell}");
    text
}

fn run_with_stdin(bin: &str, args: &[&str], stdin_data: &str) -> Output {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {bin}: {e}"));
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin_data.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn bash_complete(script: &str, words_expr: &str) -> Vec<String> {
    let runner = format!(
        "{script}\nCOMP_WORDS=({words_expr})\nCOMP_CWORD=$((${{#COMP_WORDS[@]}} - 1))\n_harnctl\nprintf '%s\\n' \"${{COMPREPLY[@]}}\"\n"
    );
    let out = run_with_stdin("/bin/bash", &[], &runner);
    assert!(
        out.status.success(),
        "bash failed (status {:?}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

fn zsh_complete(script: &str, words_expr: &str) -> Vec<String> {
    let harness = format!(
        r#"
compdef() {{ : }}
_describe() {{
    local tag="" desc=""
    while [[ "$1" == -* ]]; do
        if [[ "$1" == "-t" ]]; then
            shift 2
        else
            shift
        fi
    done
    tag="$1"
    shift
    local arr="$1"
    local item
    for item in "${{(@P)arr}}"; do
        print -r -- "$tag:${{item%%:*}}"
    done
    return 0
}}
compadd() {{
    local is_arr=0
    while [[ "$1" == -* ]]; do
        if [[ "$1" == "--" ]]; then
            shift
            break
        elif [[ "$1" == "-a" ]]; then
            is_arr=1
            shift
        else
            shift
        fi
    done
    if [[ "$is_arr" -eq 1 ]]; then
        local arr="$1"
        local item
        for item in "${{(@P)arr}}"; do
            print -r -- "add:$item"
        done
    else
        local item
        for item in "$@"; do
            print -r -- "add:$item"
        done
    fi
    return 0
}}
compset() {{
    return 0
}}
_files() {{
    print -r -- "files"
    return 0
}}
{script}
words=({words_expr})
CURRENT=${{#words[@]}}
_harnctl
"#
    );
    let out = run_with_stdin("/bin/zsh", &["-f"], &harness);
    assert!(
        out.status.success(),
        "zsh failed (status {:?}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

#[test]
fn cli_completions_help_and_errors() {
    let help = harnctl().args(["completions", "--help"]).output().unwrap();
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("bash"));
    assert!(help_text.contains("zsh"));
    assert!(help_text.contains("fish"));

    for bad in [vec!["completions"], vec!["completions", "tcsh"], vec!["completions", "bash", "extra"]] {
        let out = harnctl().args(&bad).output().unwrap();
        assert!(!out.status.success(), "expected failure for {bad:?}");
    }
}

#[test]
fn completions_are_deterministic_across_shells() {
    for shell in ["bash", "zsh", "fish"] {
        assert_eq!(generate(shell), generate(shell), "{shell} not deterministic");
    }
}

#[test]
fn bash_syntax_and_behavior() {
    let script = generate("bash");
    let syntax = run_with_stdin("/bin/bash", &["-n"], &script);
    assert!(
        syntax.status.success(),
        "bash -n failed: {}",
        String::from_utf8_lossy(&syntax.stderr)
    );

    // Root completion
    let root = bash_complete(&script, "harnctl ''");
    for expected in ["claude", "codex", "antigravity", "completions", "--help", "--version"] {
        assert!(root.contains(&expected.to_owned()), "missing {expected} in {root:?}");
    }

    // Completions shell choices
    let shells = bash_complete(&script, "harnctl completions ''");
    assert_eq!(shells, vec!["bash", "zsh", "fish", "-h", "--help"]);
    let shell_prefix = bash_complete(&script, "harnctl completions b");
    assert_eq!(shell_prefix, vec!["bash"]);

    // Harness root includes --trace and commands
    let claude_root = bash_complete(&script, "harnctl claude ''");
    assert!(claude_root.contains(&"--trace".to_owned()));
    assert!(claude_root.contains(&"cli".to_owned()));
    assert!(claude_root.contains(&"bindings".to_owned()));

    // --trace is skipped at position 2 (all 3 forms: --trace, --trace=PATH, and split =)
    let after_trace = bash_complete(&script, "harnctl claude --trace ''");
    assert!(after_trace.contains(&"cli".to_owned()));
    assert!(!after_trace.contains(&"--trace".to_owned()));

    let after_trace_eq = bash_complete(&script, "harnctl claude --trace=/tmp/t.log cli ''");
    assert!(after_trace_eq.contains(&"print".to_owned()));
    assert!(after_trace_eq.contains(&"launch".to_owned()));

    let after_trace_split = bash_complete(&script, "harnctl claude --trace = /tmp/t.log cli ''");
    assert!(after_trace_split.contains(&"print".to_owned()));

    // Hybrid parent+command node: cli print suggests both child `stream` and flags
    let print_root = bash_complete(&script, "harnctl claude cli print ''");
    assert!(print_root.contains(&"stream".to_owned()));
    assert!(print_root.contains(&"--effort".to_owned()));
    assert!(print_root.contains(&"--help".to_owned()));

    // Once a flag is given on cli print, child `stream` is no longer suggested
    let print_after_flag = bash_complete(&script, "harnctl claude cli print --effort high ''");
    assert!(!print_after_flag.contains(&"stream".to_owned()));
    assert!(print_after_flag.contains(&"--output-format".to_owned()));

    // Descending into cli print stream
    let print_stream = bash_complete(&script, "harnctl claude cli print stream ''");
    assert!(print_stream.contains(&"--include-partial-messages".to_owned()));
    assert!(!print_stream.contains(&"stream".to_owned()));

    // Enum choices: space-separated, unsplit =, and bash3 split =
    let effort_space = bash_complete(&script, "harnctl claude cli print --effort ''");
    assert_eq!(effort_space, vec!["low", "medium", "high", "xhigh", "max"]);

    let effort_eq_unsplit = bash_complete(&script, "harnctl claude cli print --effort=h");
    assert_eq!(effort_eq_unsplit, vec!["--effort=high"]);

    let effort_eq_split_empty = bash_complete(&script, "harnctl claude cli print --effort =");
    assert_eq!(
        effort_eq_split_empty,
        vec!["=low", "=medium", "=high", "=xhigh", "=max"]
    );

    let effort_eq_split_prefix = bash_complete(&script, "harnctl claude cli print --effort = h");
    assert_eq!(effort_eq_split_prefix, vec!["high"]);

    // Short flags: -m expects value (no flag spam), -f takes no value (back to flags)
    let short_val = bash_complete(&script, "harnctl claude cli plugin tag preview -m ''");
    assert!(short_val.is_empty(), "expected empty while waiting for -m value: {short_val:?}");

    let short_bool = bash_complete(&script, "harnctl claude cli plugin tag preview -f ''");
    assert!(short_bool.contains(&"--message".to_owned()));

    // Multi-arg option (arity=2): --on EVENT EXECUTABLE
    let on_arg1 = bash_complete(&script, "harnctl claude cli launch --on ''");
    assert!(on_arg1.is_empty(), "expected empty at arg 1 of --on: {on_arg1:?}");
    let on_arg2 = bash_complete(&script, "harnctl claude cli launch --on PreToolUse ''");
    assert!(on_arg2.is_empty(), "expected empty at arg 2 of --on: {on_arg2:?}");
    let on_done = bash_complete(&script, "harnctl claude cli launch --on PreToolUse ./h.sh ''");
    assert!(on_done.contains(&"--model".to_owned()));

    // Antigravity command & choice check
    let agy_print = bash_complete(&script, "harnctl antigravity cli print --output-format ''");
    assert_eq!(agy_print, vec!["text", "json", "stream-json"]);

    // Bindings flags (dynamically picked up from scope / discovery contracts)
    let claude_bindings = bash_complete(&script, "harnctl claude bindings ''");
    assert!(claude_bindings.contains(&"--summary".to_owned()));
    assert!(claude_bindings.contains(&"--instance".to_owned()));

    // Positional argument followed by command flags
    let after_pos = bash_complete(&script, "harnctl claude cli plugin validate ./my-plugin ''");
    assert!(after_pos.contains(&"--strict".to_owned()));
    assert!(after_pos.contains(&"--profile".to_owned()));

    // Passthrough -- suppresses all suggestions
    let after_dd = bash_complete(&script, "harnctl claude cli launch -- ''");
    assert!(after_dd.is_empty(), "expected empty after --: {after_dd:?}");
    let after_dd_flag = bash_complete(&script, "harnctl claude cli launch -- --m");
    assert!(after_dd_flag.is_empty(), "expected empty after -- --m: {after_dd_flag:?}");
}

#[test]
fn zsh_syntax_compinit_and_behavior() {
    let script = generate("zsh");
    assert!(script.starts_with("#compdef harnctl\n"));

    let tmp = std::env::temp_dir().join(format!("harnctl-zsh-test-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let comp_file = tmp.join("_harnctl");
    std::fs::write(&comp_file, &script).unwrap();

    let syntax = Command::new("/bin/zsh")
        .args(["-f", "-n"])
        .arg(&comp_file)
        .output()
        .unwrap();
    assert!(
        syntax.status.success(),
        "zsh -n failed: {}",
        String::from_utf8_lossy(&syntax.stderr)
    );

    // Verify compinit + sourcing in an isolated ZDOTDIR does not error
    let init_cmd = format!(
        "ZDOTDIR={d} /bin/zsh -f -c 'autoload -Uz compinit && compinit -u -d {d}/.zcompdump && source {f} && (( $+functions[_harnctl] ))'",
        d = tmp.display(),
        f = comp_file.display()
    );
    let init_out = Command::new("/bin/zsh").args(["-f", "-c", &init_cmd]).output().unwrap();
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(
        init_out.status.success(),
        "zsh compinit+source failed: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );

    // Root completion
    let root = zsh_complete(&script, "harnctl ''");
    assert!(root.contains(&"harnctl:claude".to_owned()));
    assert!(root.contains(&"harnctl:completions".to_owned()));

    // Completions shell choices
    let shells = zsh_complete(&script, "harnctl completions ''");
    assert!(shells.contains(&"shell:bash".to_owned()));
    assert!(shells.contains(&"shell:zsh".to_owned()));
    assert!(shells.contains(&"shell:fish".to_owned()));

    // Respect --trace (no duplicate --trace, advances into command tree)
    let harness_root = zsh_complete(&script, "harnctl claude ''");
    assert!(harness_root.contains(&"option:--trace".to_owned()));
    let harness_after_trace = zsh_complete(&script, "harnctl claude --trace ''");
    assert!(!harness_after_trace.contains(&"option:--trace".to_owned()));
    assert!(harness_after_trace.contains(&"subcommand:cli".to_owned()));

    let after_trace = zsh_complete(&script, "harnctl codex --trace=/tmp/t.log app-server turn events ''");
    assert!(after_trace.contains(&"subcommand:stream".to_owned()));
    assert!(after_trace.contains(&"option:--help".to_owned()));

    // Enum choices
    let effort = zsh_complete(&script, "harnctl claude cli print --effort ''");
    assert_eq!(
        effort,
        vec!["add:low", "add:medium", "add:high", "add:xhigh", "add:max"]
    );

    let effort_eq = zsh_complete(&script, "harnctl claude cli print --effort=hi");
    assert_eq!(
        effort_eq,
        vec!["add:low", "add:medium", "add:high", "add:xhigh", "add:max"]
    );

    // Arity=2 option
    let on_arg2 = zsh_complete(&script, "harnctl claude cli launch --on PreToolUse ''");
    assert!(on_arg2.is_empty(), "expected empty at arg 2 of --on: {on_arg2:?}");
    let on_done = zsh_complete(&script, "harnctl claude cli launch --on PreToolUse ./h.sh ''");
    assert!(on_done.contains(&"option:--model".to_owned()));

    // Bindings flags & positional followed by flags
    let claude_bindings = zsh_complete(&script, "harnctl claude bindings ''");
    assert!(claude_bindings.contains(&"option:--summary".to_owned()));
    assert!(claude_bindings.contains(&"option:--instance".to_owned()));

    let after_pos = zsh_complete(&script, "harnctl claude cli plugin validate ./my-plugin ''");
    assert!(after_pos.contains(&"option:--strict".to_owned()));

    // Passthrough --
    let after_dd = zsh_complete(&script, "harnctl claude cli launch -- ''");
    assert!(after_dd.is_empty(), "expected empty after --: {after_dd:?}");
}

#[test]
fn fish_structure_and_optional_syntax() {
    let script = generate("fish");
    assert!(script.starts_with("# fish completion for harnctl\n"));
    assert!(script.contains("complete -c harnctl -e"));
    assert!(script.contains("function __harnctl_ctx"));
    assert!(script.contains("__harnctl_ctx_is passthrough"));
    assert!(script.contains("val:claude/cli/print:effort"));
    assert!(script.contains("low medium high xhigh max"));
    assert!(script.contains("--trace"));

    // Verify balanced blocks in fish script
    let mut depth = 0isize;
    for line in script.lines() {
        let t = line.trim();
        if t.starts_with("function ")
            || t.starts_with("if ")
            || t.starts_with("while ")
            || t.starts_with("switch ")
        {
            depth += 1;
        } else if t == "end" {
            depth -= 1;
            assert!(depth >= 0, "unbalanced end in fish script");
        }
    }
    assert_eq!(depth, 0, "unclosed block in fish script");

    // Run fish -n only if fish is installed
    if let Ok(path) = Command::new("/usr/bin/which").arg("fish").output()
        && path.status.success()
    {
        let syntax = run_with_stdin("fish", &["-n"], &script);
        assert!(
            syntax.status.success(),
            "fish -n failed: {}",
            String::from_utf8_lossy(&syntax.stderr)
        );
    }
}
