//! Read-only, text-only Claude Code history for clients without the Agent SDK.
use super::*;
use std::io::{Seek, SeekFrom};
use std::time::UNIX_EPOCH;

const PAGE: usize = 40;
const SAMPLE: u64 = 128 * 1024;

fn visible(row: &Value, id: &str) -> bool {
    row["sessionId"] == id
        && row["isSidechain"] != true
        && row["isMeta"] != true
        && row["isCompactSummary"] != true
        && row["isVisibleInTranscriptOnly"] != true
        && matches!(row["type"].as_str(), Some("assistant" | "user"))
        && row["message"]["role"] == row["type"]
}

fn summary(path: &Path, id: &str, updated: u128) -> Result<Option<Value>> {
    let (mut file, size) =
        open_regular_nofollow(path, Some(current_uid()), "missing transcript", None)?;
    let mut cwd = None;
    let mut prompt = None;
    let mut title = None;
    // The first user turn identifies the project. Renames are appended at the end.
    for offset in [0, size.saturating_sub(SAMPLE).max(SAMPLE)] {
        if offset >= size {
            break;
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        (&mut file).take(SAMPLE).read_to_end(&mut bytes)?;
        for line in bytes.split(|b| *b == b'\n') {
            let Ok(row) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            if row["sessionId"] == id && row["type"] == "custom-title" {
                title = row["customTitle"]
                    .as_str()
                    .map(|s| s.chars().take(160).collect::<String>());
            }
            if !visible(&row, id) {
                continue;
            }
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
                    .map(|s| s.chars().take(480).collect::<String>());
            }
        }
    }
    Ok(cwd.map(|dir| json!({"id":id,"path":dir,"updated":updated,"custom_title":title,"first_prompt":prompt})))
}

/// Page through root conversations, ignoring subagents and unsafe store entries.
pub fn index(cursor: Option<&str>) -> Result<Value> {
    let start = cursor.unwrap_or("0").parse::<usize>()?;
    let config = resolve_config_dir()?;
    let projects = config.join("projects");
    for dir in [&config, &projects] {
        if !dir.try_exists()? {
            return Ok(json!({"rows":[],"next":null}));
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
    for (i, (updated, id, path)) in files.iter().enumerate().skip(start) {
        if rows.len() == PAGE {
            next = Some(i.to_string());
            break;
        }
        if let Some(row) = summary(path, id, *updated)? {
            rows.push(row);
        }
    }
    Ok(json!({"rows":rows,"next":next}))
}

/// Keep recent visible messages within the read worker's response budget.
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
