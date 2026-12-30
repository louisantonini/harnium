//! Read-only, text-only Claude Code history for clients without the Agent SDK.
use super::*;
use std::io::{Seek, SeekFrom};
use std::time::UNIX_EPOCH;

const SEARCH: u64 = MAX_LINE_BYTES as u64;
const MAX_CANDIDATES: usize = 100;
const MAX_CHARS: usize = 16384;

struct Projection {
    limit: usize,
    title: usize,
    prompt: usize,
}

impl Projection {
    fn new(inputs: &crate::core::Inputs) -> Result<Self> {
        let bound = |key: &str, default, max| -> Result<usize> {
            let value = inputs
                .text(key)
                .map(|s| s.parse())
                .transpose()?
                .unwrap_or(default);
            if !(1..=max).contains(&value) {
                return Err(format!("invalid --{key}").into());
            }
            Ok(value)
        };
        Ok(Self {
            limit: bound("limit", 40, MAX_CANDIDATES)?,
            title: bound("title-chars", 4096, MAX_CHARS)?,
            prompt: bound("prompt-chars", 4096, MAX_CHARS)?,
        })
    }
}

fn excerpt(value: &str, limit: usize) -> (&str, bool) {
    match value.char_indices().nth(limit) {
        Some((end, _)) => (&value[..end], true),
        None => (value, false),
    }
}
const SAMPLE: u64 = 128 * 1024;

const ROW: Shape = Shape::Object(&[
    ("id", Shape::String),
    ("path", Shape::String),
    ("updated", Shape::Integer),
    ("custom_title", Shape::Nullable(&Shape::String)),
    ("first_prompt", Shape::Nullable(&Shape::String)),
    ("title_truncated", Shape::Boolean),
    ("prompt_truncated", Shape::Boolean),
    ("sampled", Shape::Boolean),
]);

pub(super) const INDEX: Binding = Binding::new(
    "session.index",
    "List local conversation excerpts without the SDK. Partial pages may omit sessions. Sampled rows may miss renames.",
    &Target::Call(|m| index_page(m.text("cursor").map(String::as_str), m).map(Output::Json)),
).bind(Contract::read(
    "transcript session index",
    || vec![
        flag("all-projects").required(true).help("Read all project directories"),
        option("cursor", "CURSOR").help("Continue from the previous page"),
        option("limit", "COUNT").help("Maximum sessions per page (1..=100, default 40)"),
        option("title-chars", "COUNT").help("Maximum title characters (1..=16384, default 4096)"),
        option("prompt-chars", "COUNT").help("Maximum prompt characters (1..=16384, default 4096)"),
    ],
    Shape::Object(&[
        ("rows", Shape::Array(&ROW)),
        ("next", Shape::Nullable(&Shape::String)),
        ("partial", Shape::Boolean),
    ]),
));

pub(super) const TEXT: Binding = crate::harnesses::history::text(
    "transcript session text",
    || {
        vec![
            project_arg(),
            option("session", "ID")
                .required(true)
                .help("Saved conversation UUID"),
        ]
    },
    &Target::Call(|m| {
        messages(
            Path::new(m.text("project").ok_or("missing project")?),
            m.text("session").ok_or("missing session")?,
        )
        .map(Output::Json)
    }),
);

fn visible(row: &Value, id: &str) -> bool {
    row["sessionId"] == id
        && row["isSidechain"] != true
        && row["isMeta"] != true
        && row["isCompactSummary"] != true
        && row["isVisibleInTranscriptOnly"] != true
        && matches!(row["type"].as_str(), Some("assistant" | "user"))
        && row["message"]["role"] == row["type"]
}

fn summary(
    path: &Path,
    id: &str,
    updated: u128,
    projection: &Projection,
    budget: &mut u64,
) -> Result<(Option<Value>, bool)> {
    let (mut file, size) =
        open_regular_nofollow(path, Some(current_uid()), "missing transcript", None)?;
    let mut cwd = None;
    let mut prompt = None;
    let mut title = None;
    let mut title_truncated = false;
    let mut prompt_truncated = false;
    let mut sampled = false;
    let mut visible_record = false;
    let mut partial = false;
    let mut offset = 0;
    let mut line = Vec::new();
    // Read through record boundaries until the project and opening turn are known.
    // Appended renames can then be sampled independently from the tail.
    for tail in [false, true] {
        if offset >= size {
            break;
        }
        let mut skip_fragment = false;
        if tail {
            let start = size.saturating_sub(SAMPLE);
            if offset < start || !line.ends_with(b"\n") {
                sampled = true;
                partial |= cwd.is_none() || prompt.is_none();
                // Include the preceding byte so a record exactly at the boundary survives.
                offset = offset.max(start).saturating_sub(1);
                skip_fragment = true;
            }
            file.seek(SeekFrom::Start(offset))?;
        }
        let window = (size - offset).min(SEARCH);
        let mut input = BufReader::new((&mut file).take(window));
        if skip_fragment {
            offset += input.skip_until(b'\n')? as u64;
        }
        let end = if tail { size } else { size.min(SEARCH) };
        while offset < end {
            if !tail
                && offset >= SAMPLE
                && offset < size.saturating_sub(SAMPLE)
                && cwd.is_some()
                && prompt.is_some()
            {
                break;
            }
            line.clear();
            let n = input.read_until(b'\n', &mut line)?;
            offset += n as u64;
            if n == 0 || (offset < size && !line.ends_with(b"\n")) {
                partial = true;
                break;
            }
            let Ok(row) = serde_json::from_slice::<Value>(&line) else {
                partial = true;
                continue;
            };
            if row["sessionId"] == id && row["type"] == "custom-title" {
                title = row["customTitle"].as_str().map(|s| {
                    let (text, cut) = excerpt(s, projection.title);
                    title_truncated = cut;
                    text.to_owned()
                });
            }
            if !visible(&row, id) {
                continue;
            }
            visible_record = true;
            if cwd.is_none()
                && let Some(dir) = row["cwd"].as_str()
                && dir.starts_with('/')
                && !dir.chars().any(char::is_control)
                && path.parent().and_then(Path::file_name) == Some(encode_project_dir(dir).as_ref())
            {
                cwd = Some(dir.to_owned());
            }
            if prompt.is_none() && row["type"] == "user" {
                let content = &row["message"]["content"];
                prompt = content
                    .as_str()
                    .or_else(|| {
                        content.as_array()?.iter().find(|b| b["type"] == "text")?["text"].as_str()
                    })
                    .map(|s| {
                        let (text, cut) = excerpt(s, projection.prompt);
                        prompt_truncated = cut;
                        text.to_owned()
                    });
            }
        }
        *budget -= window - input.get_ref().limit();
    }
    partial |= visible_record && cwd.is_none();
    let row = cwd.map(|dir| json!({
        "id": id, "path": dir, "updated": updated, "custom_title": title, "first_prompt": prompt,
        "title_truncated": title_truncated, "prompt_truncated": prompt_truncated, "sampled": sampled,
    }));
    Ok((row, partial))
}

/// Page through root conversations, ignoring subagents and unsafe store entries.
pub fn index(cursor: Option<&str>) -> Result<Value> {
    index_page(cursor, &crate::core::Inputs::default())
}

fn index_page(cursor: Option<&str>, inputs: &crate::core::Inputs) -> Result<Value> {
    let projection = Projection::new(inputs)?;
    let start = cursor.unwrap_or("0").parse::<usize>()?;
    let config = resolve_config_dir()?;
    let projects = config.join("projects");
    for dir in [&config, &projects] {
        if !dir.try_exists()? {
            return Ok(json!({"rows":[],"next":null,"partial":false}));
        }
        ensure_owned_dir(dir, current_uid(), "missing history directory")?;
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(projects)? {
        let project = entry?.path();
        if ensure_owned_dir(&project, current_uid(), "missing project").is_err() {
            continue;
        }
        for item in fs::read_dir(project)? {
            let item = item?;
            let path = item.path();
            let Some(id) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".jsonl"))
                .filter(|s| super::super::launch::uuid(s))
            else {
                continue;
            };
            if !item.file_type()?.is_file() {
                continue;
            }
            let updated = item
                .metadata()?
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            files.push((updated, id.to_owned(), path));
        }
    }
    files.sort_unstable_by(|a, b| b.cmp(a));
    let mut rows = Vec::new();
    let mut next = None;
    let mut budget = MAX_FILE_BYTES;
    let mut partial = false;
    for (i, (updated, id, path)) in files.iter().enumerate().skip(start) {
        if rows.len() == projection.limit
            || i - start >= MAX_CANDIDATES
            || budget < SEARCH + SAMPLE + 1
        {
            next = Some(i.to_string());
            break;
        }
        let (row, incomplete) = summary(path, id, *updated, &projection, &mut budget)?;
        partial |= incomplete;
        if let Some(row) = row {
            rows.push(row);
        }
    }
    Ok(json!({"rows":rows,"next":next,"partial":partial}))
}

/// Return recent visible messages with bounded text and record counts.
pub fn messages(project: &Path, id: &str) -> Result<Value> {
    let mut file = message_file(project, id)?;
    let size = file.metadata()?.len();
    let mut partial = size > MAX_FILE_BYTES;
    if partial {
        file.seek(SeekFrom::End(-(MAX_FILE_BYTES as i64)))?;
    }
    let mut input = BufReader::new(file.take(MAX_FILE_BYTES));
    if partial {
        input.skip_until(b'\n')?;
    }
    let mut messages = std::collections::VecDeque::new();
    let mut total = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut input)
            .take(MAX_LINE_BYTES as u64)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if !line.ends_with(b"\n") && line.len() == MAX_LINE_BYTES {
            input.skip_until(b'\n')?;
            partial = true;
            continue;
        }
        let Ok(row) = serde_json::from_slice::<Value>(&line) else {
            partial = true;
            continue;
        };
        if !visible(&row, id) {
            continue;
        }
        let user = row["type"] == "user";
        let content = &row["message"]["content"];
        for text in content.as_str().into_iter().chain(
            content
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str()),
        ) {
            if text.trim().is_empty() {
                continue;
            }
            messages.push_back(json!({"user":user,"text":text}));
            total += text.len();
            while messages.len() > MAX_MESSAGES_LIMIT || total > 6 * 1024 * 1024 {
                total -= messages.pop_front().unwrap()["text"]
                    .as_str()
                    .unwrap()
                    .len();
                partial = true;
            }
        }
    }
    Ok(json!({"messages":messages,"partial":partial}))
}
