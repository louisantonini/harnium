use crate::core::{Binding, Implementation, Output, Result, Target, contract::*};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};
use std::process::{Command, Stdio};

pub const DEFAULT_CONVERSATIONS_LIMIT: u32 = 20;
pub const CONVERSATIONS_LIST_SCOPE: &str = "account_wide";
pub const CONVERSATIONS_LIST_SOURCE: &str = "native_cli";
#[allow(dead_code)]
pub const CONVERSATIONS_LIST_VERIFICATION_SCOPE: &str = "synthetic fake agy CLI argv and output fixtures only (real agy binary not invoked, no user data or account access)";

const CONVERSATIONS_LIST_SHAPE: Shape = Shape::Object(&[
    ("scope", Shape::String),
    ("project_scoped", Shape::Boolean),
    ("source", Shape::String),
    ("limit", Shape::Integer),
    ("all", Shape::Boolean),
    ("output", Shape::String),
    ("lines", Shape::Array(&Shape::String)),
]);

fn conversations_list_args() -> Vec<Arg> {
    vec![
        option("limit", "COUNT")
            .help("Maximum saved conversations to list (default 20, 0 for all)"),
    ]
}

pub const INVENTORY: &[Binding] = &[
    Binding::new(
        "session.conversations.list",
        "List account-wide saved conversations via native CLI (read-only; unlike project-scoped ACP session list)",
        "agy conversations list --help · --limit",
        &Implementation::native(Target::Library(list_conversations)),
    )
    .bind(Contract::read(
        "cli conversations list",
        conversations_list_args,
        CONVERSATIONS_LIST_SHAPE,
    )),
    Binding::discovered("cli",
        "session.conversations.clean",
        "Delete old or specific saved conversations matching age, size and retention filters",
        "agy conversations clean --help",
    ),
    Binding::discovered("cli",
        "session.conversations.clean.preview",
        "Preview saved conversations matched for deletion without modifying disk",
        "agy conversations clean --help · --dry-run",
    ),
    Binding::discovered("cli",
        "session.conversations.compact",
        "Shrink idle conversations while keeping pre-compact originals as backups",
        "agy conversations compact --help",
    ),
    Binding::discovered("cli",
        "session.conversations.compact.preview",
        "Preview idle conversations matched for compaction without modifying disk",
        "agy conversations compact --help · --dry-run",
    ),
    Binding::discovered("cli",
        "session.conversations.compact.undo",
        "Restore saved conversations from their pre-compact backups",
        "agy conversations compact --help · --undo",
    ),
    Binding::discovered("cli",
        "session.conversations.compact.delete-backups",
        "Delete all or selected pre-compact conversation backups",
        "agy conversations compact --help · --delete-backups",
    ),
    Binding::discovered("cli",
        "session.continue",
        "Continue the most recent conversation",
        "agy --help · --continue / -c",
    ),
    Binding::new(
        "session.resume",
        "Resume a previous conversation by ID",
        "agy --help · --conversation / --resume / -r",
        &Implementation::native(Target::Library(super::launch::launch)),
    )
    .parameter("cli launch", "resume"),
    Binding::discovered("cli",
        "session.project.select",
        "Select a local or remote project by ID or name for the current CLI session",
        "agy --help · --project",
    ),
    Binding::discovered("cli",
        "session.project.create",
        "Create a new project for the current CLI session",
        "agy --help · --new-project",
    ),
    Binding::discovered("cli",
        "session.remote-agent",
        "Run the session's conversations using remote agents in a named or default remote project",
        "agy --help · --remote-agent",
    ),
    Binding::discovered("cli",
        "session.remote-control.start",
        "Register and start the boot-scoped remote-control daemon with an optional instance name",
        "agy remote-control start --help",
    ),
    Binding::discovered("cli",
        "session.remote-control.start.login-scoped",
        "Register and start the remote-control daemon scoped to the current login session",
        "agy remote-control start --help · --session",
    ),
    Binding::discovered("cli",
        "session.remote-control.status",
        "Show the remote-control daemon status",
        "agy remote-control status --help",
    ),
    Binding::discovered("cli",
        "session.remote-control.stop",
        "Stop and unregister the remote-control daemon",
        "agy remote-control stop --help",
    ),
    Binding::discovered("cli",
        "session.remote-control.session",
        "Create a remote connection for the CLI session on startup",
        "agy --help · --remote-control",
    ),
    Binding::discovered("cli",
        "session.mic-serve",
        "Serve this machine's microphone over a local listen address to a CLI on another host",
        "agy mic-serve --help",
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConversationsListRequest {
    pub limit: u32,
}

impl Default for ConversationsListRequest {
    fn default() -> Self {
        Self {
            limit: DEFAULT_CONVERSATIONS_LIMIT,
        }
    }
}

impl ConversationsListRequest {
    pub const fn new(limit: u32) -> Self {
        Self { limit }
    }

    pub const fn is_all(self) -> bool {
        self.limit == 0
    }

    pub fn argv(self) -> [String; 4] {
        [
            "conversations".to_owned(),
            "list".to_owned(),
            "--limit".to_owned(),
            self.limit.to_string(),
        ]
    }

    pub fn command(self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.args(self.argv());
        cmd.stdin(Stdio::null());
        cmd
    }
}

pub fn parse_limit_value(raw: &str) -> Result<u32> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err("expected non-negative integer for --limit (0 for all)".into());
    }
    raw.parse::<u32>()
        .map_err(|_| "expected non-negative integer for --limit (0 for all)".into())
}

fn parse_request(matches: &ArgMatches) -> Result<ConversationsListRequest> {
    let limit = match matches.get_one::<String>("limit") {
        None => DEFAULT_CONVERSATIONS_LIMIT,
        Some(raw) => parse_limit_value(raw)?,
    };
    Ok(ConversationsListRequest::new(limit))
}

pub fn format_conversations_list_response(
    request: ConversationsListRequest,
    raw_output: &str,
) -> Value {
    let lines: Vec<&str> = raw_output
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .filter(|line| !line.trim().is_empty())
        .collect();
    json!({
        "scope": CONVERSATIONS_LIST_SCOPE,
        "project_scoped": false,
        "source": CONVERSATIONS_LIST_SOURCE,
        "limit": request.limit,
        "all": request.is_all(),
        "output": raw_output,
        "lines": lines,
    })
}

pub fn list_conversations_with_program(
    program: &str,
    request: ConversationsListRequest,
) -> Result<Value> {
    let output = request
        .command(program)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        return Err(if detail.is_empty() {
            format!("agy conversations list failed ({})", output.status).into()
        } else {
            format!(
                "agy conversations list failed ({}): {detail}",
                output.status
            )
            .into()
        });
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|_| "agy conversations list produced non-UTF-8 output")?;
    Ok(format_conversations_list_response(request, &stdout))
}

fn list_conversations(matches: &ArgMatches) -> Result<Output> {
    let request = parse_request(matches)?;
    Ok(Output::Json(list_conversations_with_program(
        "agy", request,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_explicit_argv_are_read_only() {
        let default_req = ConversationsListRequest::default();
        assert_eq!(default_req.limit, 20);
        assert!(!default_req.is_all());
        assert_eq!(
            default_req.argv(),
            ["conversations", "list", "--limit", "20"]
        );

        let all_req = ConversationsListRequest::new(0);
        assert!(all_req.is_all());
        assert_eq!(all_req.argv(), ["conversations", "list", "--limit", "0"]);

        let custom_req = ConversationsListRequest::new(7);
        assert!(!custom_req.is_all());
        assert_eq!(custom_req.argv(), ["conversations", "list", "--limit", "7"]);
    }

    #[test]
    fn parse_limit_rejects_invalid_values() {
        assert_eq!(parse_limit_value("0").unwrap(), 0);
        assert_eq!(parse_limit_value("20").unwrap(), 20);
        assert_eq!(parse_limit_value("100").unwrap(), 100);
        for bad in [
            "",
            " ",
            "-1",
            "+5",
            " 10",
            "10 ",
            "abc",
            "1.5",
            "4294967296",
        ] {
            assert!(
                parse_limit_value(bad).is_err(),
                "expected invalid limit for {bad:?}"
            );
        }
    }

    #[test]
    fn formatted_response_marks_native_account_wide_scope() {
        let value = format_conversations_list_response(
            ConversationsListRequest::default(),
            "conv-1\t12 KB\tProject A\n\nconv-2\t8 KB\tProject B\r\n",
        );
        assert!(CONVERSATIONS_LIST_SHAPE.accepts(&value));
        assert_eq!(value["scope"], "account_wide");
        assert_eq!(value["project_scoped"], false);
        assert_eq!(value["source"], "native_cli");
        assert_eq!(value["limit"], 20);
        assert_eq!(value["all"], false);
        assert_eq!(
            value["lines"],
            json!(["conv-1\t12 KB\tProject A", "conv-2\t8 KB\tProject B"])
        );
    }

    #[test]
    fn empty_output_is_valid_account_wide_response() {
        let value = format_conversations_list_response(ConversationsListRequest::new(0), "");
        assert!(CONVERSATIONS_LIST_SHAPE.accepts(&value));
        assert_eq!(value["limit"], 0);
        assert_eq!(value["all"], true);
        assert_eq!(value["output"], "");
        assert_eq!(value["lines"], json!([]));
    }
}
