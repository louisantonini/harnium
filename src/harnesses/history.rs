//! Explicit text-only reads. Native list and transcript operations retain the full records.
use crate::core::{Binding, Inputs, Output, Result, Target, contract::*};
use clap::Arg;
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(super) enum Source {
    Codex,
    Claude,
    Antigravity,
}
use Source::*;
type Read = fn(&Inputs) -> Result<Output>;

fn data(out: Output) -> Result<Value> {
    match out {
        Output::Json(v) => Ok(v),
        _ => Err("expected structured history".into()),
    }
}

pub(super) const fn index(
    path: &'static str,
    args: fn() -> Vec<Arg>,
    target: &'static Target,
) -> Binding {
    const ROW: Shape = Shape::Object(&[
        ("id", Shape::String),
        ("path", Shape::Nullable(&Shape::String)),
        ("name", Shape::Nullable(&Shape::String)),
        ("title", Shape::Nullable(&Shape::String)),
        ("custom_title", Shape::Nullable(&Shape::String)),
        ("summary", Shape::Nullable(&Shape::String)),
        ("preview", Shape::Nullable(&Shape::String)),
        ("first_prompt", Shape::Nullable(&Shape::String)),
        ("parent", Shape::Nullable(&Shape::String)),
        ("updated", Shape::Any),
    ]);
    const PAGE: Shape = Shape::Object(&[
        ("rows", Shape::Array(&ROW)),
        ("next", Shape::Nullable(&Shape::String)),
    ]);
    Binding::new(
        "session.index",
        "List session metadata with an opaque next cursor. Update times are Unix milliseconds or native RFC 3339 strings.",
        target,
    ).bind(Contract::read(path, args, PAGE))
}

pub(super) fn scope(source: Source) -> Vec<Arg> {
    let mut args = vec![
        option("project", "DIR")
            .required_unless_present("all-projects")
            .help("Only this project directory"),
        flag("all-projects")
            .conflicts_with("project")
            .help("Include every project directory"),
        option("cursor", "CURSOR").help("Continue from the previous page's next cursor"),
    ];
    if !matches!(source, Antigravity) {
        args.push(
            option("limit", "COUNT").help("Maximum number of sessions per page (default 40)"),
        );
    }
    if matches!(source, Claude) {
        args.push(sdk());
    }
    args
}
fn sdk() -> Arg {
    option("sdk", "PACKAGE_DIR")
        .required(true)
        .help("Path to the pinned Agent SDK package")
}

fn set(m: &mut Inputs, key: &str, value: &str) {
    m.values.insert(key.to_owned(), vec![value.to_owned()]);
}
pub(super) fn page(source: Source, args: &Inputs, read: Read) -> Result<Output> {
    let mut m = args.clone();
    if !matches!(source, Antigravity) && !m.contains("limit") {
        set(&mut m, "limit", "40");
    }
    match source {
        Codex => {
            set(&mut m, "sort-key", "updated_at");
            set(&mut m, "sort-direction", "desc");
        }
        Claude => {
            if let Some(cursor) = m.values.remove("cursor") {
                m.values.insert("offset".into(), cursor);
            }
        }
        Antigravity => {}
    }
    let raw = data(read(&m)?)?;
    let records = match source {
        Codex => &raw["data"],
        Claude => &raw,
        Antigravity => &raw["sessions"],
    }
    .as_array()
    .ok_or("missing session list")?;
    let next = match source {
        Codex => raw["nextCursor"].clone(),
        Antigravity => raw["next_cursor"].clone(),
        Claude => {
            let limit = m.text("limit").ok_or("missing limit")?.parse::<usize>()?;
            let start = m
                .text("offset")
                .map(|v| v.parse::<usize>())
                .transpose()?
                .unwrap_or(0);
            if records.len() == limit {
                json!(
                    start
                        .checked_add(limit)
                        .ok_or("invalid offset")?
                        .to_string()
                )
            } else {
                Value::Null
            }
        }
    };
    let rows = records
        .iter()
        .map(|r| {
            let (id, updated) = match source {
                Codex => (
                    &r["id"],
                    json!(r["updatedAt"].as_i64().and_then(|t| t.checked_mul(1000))),
                ),
                Claude => (&r["sessionId"], r["lastModified"].clone()),
                Antigravity => (&r["id"], r["updated_at"].clone()),
            };
            json!({
                "id": id, "path": r["cwd"], "parent": r["parentThreadId"], "updated": updated,
                "name": r["name"], "title": r["title"], "custom_title": r["customTitle"],
                "summary": r["summary"], "preview": r["preview"], "first_prompt": r["firstPrompt"],
            })
        })
        .collect::<Vec<_>>();
    Ok(Output::Json(json!({"rows":rows,"next":next})))
}

pub(super) const fn text(
    path: &'static str,
    args: fn() -> Vec<Arg>,
    target: &'static Target,
) -> Binding {
    const PAGE: Shape = Shape::Object(&[
        (
            "messages",
            Shape::Array(&Shape::Object(&[
                ("user", Shape::Boolean),
                ("text", Shape::String),
            ])),
        ),
        ("partial", Shape::Boolean),
    ]);
    Binding::new(
        "session.text",
        "Read chronological user and assistant text only, excluding tools, images and system events. Reports page truncation.",
        target,
    ).bind(Contract::read(path, args, PAGE))
}

pub(super) fn text_args(source: Source) -> Vec<Arg> {
    let mut args = vec![
        option("project", "DIR")
            .required(true)
            .help("Directory owning the saved conversation"),
        option("session", "ID")
            .required(true)
            .help("Saved conversation UUID"),
    ];
    match source {
        Claude => args.push(sdk()),
        Codex => args.extend([
            option("limit", "COUNT").help("Number of most recent turns"),
            option("max-frame-bytes", "BYTES").help("Maximum bytes per response line"),
        ]),
        Antigravity => args.push(
            option("limit", "COUNT").help("Maximum transcript steps from the start (1 to 1024)"),
        ),
    }
    args
}

pub(super) fn messages(source: Source, args: &Inputs, read: Read) -> Result<Output> {
    let mut m = args.clone();
    let id = args.text("session").ok_or("expected --session")?;
    match source {
        Codex => {
            set(&mut m, "THREAD_ID", id);
            set(&mut m, "sort-direction", "desc");
            set(&mut m, "items-view", "full");
            m.flags
                .extend(["defer-images".into(), "experimental".into()]);
        }
        Claude => set(&mut m, "SESSION_ID", id),
        Antigravity => {}
    }
    extract(source, &data(read(&m)?)?)
}

fn extract(source: Source, raw: &Value) -> Result<Output> {
    let mut rows = Vec::new();
    let mut add = |user: bool, v: &Value| {
        if let Some(text) = v.as_str().filter(|s| !s.trim().is_empty()) {
            rows.push(json!({"user":user,"text":text}));
        }
    };
    match source {
        Codex => {
            for turn in raw["data"].as_array().ok_or("missing turns")?.iter().rev() {
                for item in turn["items"].as_array().ok_or("missing items")? {
                    if item["type"] == "userMessage" {
                        for c in item["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|c| c["type"] == "text")
                        {
                            add(true, &c["text"]);
                        }
                    } else if item["type"] == "agentMessage" {
                        add(false, &item["text"]);
                    }
                }
            }
        }
        Claude => {
            for msg in raw.as_array().ok_or("missing messages")? {
                if msg["type"] != "user" && msg["type"] != "assistant" {
                    continue;
                }
                let content = &msg["message"]["content"];
                let user = msg["type"] == "user";
                if content.is_string() {
                    add(user, content);
                }
                for c in content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|c| c["type"] == "text")
                {
                    add(user, &c["text"]);
                }
            }
        }
        Antigravity => {
            for step in raw["steps"].as_array().ok_or("missing steps")? {
                let record = &step["record"];
                let kind = record["type"]
                    .as_str()
                    .unwrap_or("")
                    .trim_start_matches("CORTEX_STEP_TYPE_");
                if matches!(kind, "USER_INPUT" | "PLANNER_RESPONSE") {
                    let v = &record["content"];
                    add(
                        kind == "USER_INPUT",
                        if v.as_str().is_some_and(|s| !s.is_empty()) {
                            v
                        } else {
                            &record["text"]
                        },
                    );
                }
            }
        }
    }
    let partial =
        !raw["next_cursor"].is_null() || raw["has_more"] == true || raw["truncated"] == true;
    Ok(Output::Json(json!({"messages":rows,"partial":partial})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projections_keep_text_in_order_only() {
        let expected = json!([{"user":true,"text":"first"},{"user":false,"text":"second"},{"user":false,"text":"last"}]);
        let cases = [
            (
                Codex,
                json!({"next_cursor":"more","data":[
                    {"items":[{"type":"agentMessage","text":"last"}]},
                    {"items":[{"type":"userMessage","content":[{"type":"text","text":"first"},{"type":"image"}]},
                       {"type":"commandExecution","text":"excluded"},{"type":"agentMessage","text":"second"}]}
                ]}),
                true,
            ),
            (
                Claude,
                json!([
                    {"type":"user","message":{"content":"first"}},
                    {"type":"user","message":{"content":[{"type":"tool_result","text":"excluded"}]}},
                    {"type":"assistant","message":{"content":[{"type":"text","text":"second"},{"type":"text","text":"last"}]}}
                ]),
                false,
            ),
            (
                Antigravity,
                json!({"has_more":true,"steps":[
                    {"record":{"type":"CORTEX_STEP_TYPE_USER_INPUT","content":"first"}},
                    {"record":{"type":"SYSTEM_MESSAGE","content":"excluded"}},
                    {"record":{"type":"PLANNER_RESPONSE","content":"second"}},
                    {"record":{"type":"PLANNER_RESPONSE","text":"last"}}
                ]}),
                true,
            ),
        ];
        for (source, raw, partial) in cases {
            let output = data(extract(source, &raw).unwrap()).unwrap();
            assert_eq!(output["messages"], expected);
            assert_eq!(output["partial"], partial);
        }
    }
}
