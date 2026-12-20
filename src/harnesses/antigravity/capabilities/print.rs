use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use clap::{Arg, ArgMatches};
use std::process::Command;

const OUTPUT_FORMATS: [&str; 3] = ["text", "json", "stream-json"];

pub const INVENTORY: &[Binding] = &[
    Binding::new(
        "launch.print",
        "Run a single prompt non-interactively and print the response",
        "agy --help · --print, --output-format, --print-timeout",
        &Implementation::native(Target::Library(print)).tested_on(
            "1.5.31",
            "tests/antigravity_account.py",
            "authenticated disposable workspace, text output with 40s timeout",
        ),
    )
    .bind(Contract {
        path: "cli print",
        args: arguments,
        effect: Effect::Launch,
        response: Response::Native("text, json, or stream-json"),
    }),
    Binding::discovered(
        "cli",
        "launch.print.short",
        "Short CLI alias (-p) for --print",
        "agy --help · -p",
    ),
    Binding::discovered(
        "cli",
        "launch.print.prompt",
        "Long CLI alias (--prompt) for --print",
        "agy --help · --prompt",
    ),
    Binding::discovered(
        "cli",
        "launch.print.input-format",
        "Select the input format for print mode (text or stream-json)",
        "agy --help · --input-format",
    ),
    Binding::discovered(
        "cli",
        "launch.print.output-format",
        "Select the output format for print mode (text, json, or stream-json)",
        "agy --help · --output-format",
    ),
    Binding::discovered(
        "cli",
        "launch.print.json-schema",
        "Enforce structured output with an inline JSON schema or schema file",
        "agy --help · --json-schema",
    ),
    Binding::discovered(
        "cli",
        "launch.print.timeout",
        "Set a time limit for print mode",
        "agy --help · --print-timeout",
    ),
    Binding::discovered(
        "cli",
        "launch.print.disable-slash-commands",
        "Disable slash command and skill expansion in print mode",
        "agy --help · --disable-slash-commands",
    ),
    Binding::discovered(
        "cli",
        "launch.print.slash-commands",
        "Execute supported slash commands headlessly via agy --print \"/<cmd>\" with text, json, or stream-json output",
        "third_party/jetski/cli/printmode/printmode.go#runCommand",
    ),
];

fn arguments() -> Vec<Arg> {
    vec![
        option("text", "TEXT").required(true),
        option("output-format", "FORMAT").value_parser(OUTPUT_FORMATS),
        option("timeout", "DURATION"),
    ]
}

fn validate_text(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err("invalid --text: prompt must not be empty".into());
    }
    if text.contains('\0') {
        return Err("invalid --text: prompt must not contain NUL bytes".into());
    }
    Ok(())
}

fn validate_output_format(format: &str) -> Result<()> {
    if OUTPUT_FORMATS.contains(&format) {
        Ok(())
    } else {
        Err(format!("invalid --output-format: {format}").into())
    }
}

fn validate_duration(raw: &str) -> Result<()> {
    if raw.is_empty()
        || raw.starts_with('-')
        || raw.starts_with('+')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("invalid --timeout: expected positive Go duration such as 30s".into());
    }

    let mut rest = raw;
    let mut segments = 0usize;
    let mut has_nonzero = false;

    while !rest.is_empty() {
        let mut digits = 0usize;
        let bytes = rest.as_bytes();
        let mut idx = 0usize;

        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            if bytes[idx] != b'0' {
                has_nonzero = true;
            }
            digits += 1;
            idx += 1;
        }
        if idx < bytes.len() && bytes[idx] == b'.' {
            idx += 1;
            while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                if bytes[idx] != b'0' {
                    has_nonzero = true;
                }
                digits += 1;
                idx += 1;
            }
        }
        if digits == 0 {
            return Err("invalid --timeout: expected positive Go duration such as 30s".into());
        }

        let after_num = &rest[idx..];
        let unit = ["ns", "us", "µs", "μs", "ms", "s", "m", "h"]
            .into_iter()
            .find(|u| after_num.starts_with(u))
            .ok_or("invalid --timeout: unsupported or missing duration unit")?;

        rest = &after_num[unit.len()..];
        segments += 1;
    }

    if segments == 0 || !has_nonzero {
        return Err("invalid --timeout: duration must be greater than zero".into());
    }
    Ok(())
}

fn build_command(
    text: &str,
    output_format: Option<&str>,
    timeout: Option<&str>,
) -> Result<Command> {
    validate_text(text)?;
    let mut cmd = Command::new("agy");
    cmd.arg(format!("--print={text}"));
    if let Some(format) = output_format {
        validate_output_format(format)?;
        cmd.arg(format!("--output-format={format}"));
    }
    if let Some(duration) = timeout {
        validate_duration(duration)?;
        cmd.arg(format!("--print-timeout={duration}"));
    }
    Ok(cmd)
}

fn print(m: &ArgMatches) -> Result<Output> {
    let text = m
        .get_one::<String>("text")
        .map(String::as_str)
        .ok_or("missing --text")?;
    let output_format = m.get_one::<String>("output-format").map(String::as_str);
    let timeout = m.get_one::<String>("timeout").map(String::as_str);
    Ok(Output::Exec(build_command(text, output_format, timeout)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> std::result::Result<ArgMatches, clap::Error> {
        INVENTORY[0]
            .contract
            .expect("launch.print contract")
            .parser()
            .try_get_matches_from(std::iter::once("cli print").chain(args.iter().copied()))
    }

    fn argv(cmd: &Command) -> Vec<String> {
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn builds_typed_print_command_with_all_options() {
        let matches = parse(&[
            "--text",
            "summarize repo",
            "--output-format",
            "stream-json",
            "--timeout",
            "1m30s",
        ])
        .expect("parse valid args");
        let Output::Exec(cmd) = print(&matches).expect("build command") else {
            panic!("expected Output::Exec");
        };
        assert_eq!(cmd.get_program(), "agy");
        assert_eq!(
            argv(&cmd),
            vec![
                "--print=summarize repo",
                "--output-format=stream-json",
                "--print-timeout=1m30s",
            ]
        );
    }

    #[test]
    fn supports_all_output_formats_and_omitted_optional_flags() {
        let matches = parse(&["--text", "ping"]).expect("parse minimal args");
        let Output::Exec(cmd) = print(&matches).expect("build minimal command") else {
            panic!("expected Output::Exec");
        };
        assert_eq!(argv(&cmd), vec!["--print=ping"]);

        for format in OUTPUT_FORMATS {
            let m = parse(&["--text", "ping", "--output-format", format]).expect("parse format");
            let Output::Exec(cmd) = print(&m).expect("build format command") else {
                panic!("expected Output::Exec");
            };
            assert_eq!(
                argv(&cmd),
                vec!["--print=ping", &format!("--output-format={format}")]
            );
        }
    }

    #[test]
    fn rejects_raw_passthrough_and_unknown_flags() {
        assert!(parse(&["--text", "hi", "--", "--model=gemini"]).is_err());
        assert!(parse(&["--text", "hi", "--model", "gemini"]).is_err());
        assert!(parse(&["--text", "hi", "--print", "other"]).is_err());
        assert!(parse(&["--text", "hi", "extra-positional"]).is_err());
        assert!(parse(&["--output-format", "json"]).is_err());
        assert!(parse(&["--text", "hi", "--output-format", "yaml"]).is_err());
    }

    #[test]
    fn validates_text_and_go_durations() {
        for bad_text in ["", "   \n\t", "hello\0world"] {
            assert!(build_command(bad_text, None, None).is_err());
        }
        assert!(build_command("- leading dash", None, None).is_ok());

        for good in [
            "30s", "500ms", "1m30s", "1.5s", ".5s", "2h45m", "10us", "5µs",
        ] {
            assert!(validate_duration(good).is_ok(), "expected valid: {good}");
        }
        for bad in [
            "", " ", "0s", "0.0ms", "0m0s", "-30s", "+30s", "30", "30d", "s", ".s", "30s ",
            "30s--foo", "abc",
        ] {
            assert!(validate_duration(bad).is_err(), "expected invalid: {bad}");
        }
    }

    #[test]
    fn contract_descriptor_has_no_raw_passthrough() {
        let desc = INVENTORY[0]
            .contract
            .expect("launch.print contract")
            .describe();
        assert_eq!(desc["command"], "cli print");
        assert_eq!(desc["effect"], "launch");
        assert_eq!(desc["output"]["mode"], "handoff");
        let inputs = desc["inputs"].as_array().expect("inputs array");
        let names: Vec<_> = inputs.iter().map(|i| i["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["text", "output-format", "timeout"]);
        assert!(inputs.iter().all(|i| i["after_separator"] == false));
    }
}
