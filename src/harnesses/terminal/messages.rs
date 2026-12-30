//! Observe transcript message times and new assistant IDs without exposing message text.
use crate::core::Result;
use crate::harnesses::permissions::CodexTurnPolicy;
use crate::harnesses::{antigravity, claude, codex};
use serde_json::Value;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

const LIMIT: u64 = 4 * 1024 * 1024;

type Identify = fn(&Value) -> Option<Author>;

pub struct AssistantMessages {
    session: String,
    input: BufReader<File>,
    identify: Identify,
    last: Option<String>,
    timestamp: Option<String>,
    skipping: bool,
    questions: Option<CodexQuestions>,
    turn_policy: Option<CodexTurnPolicy>,
}

// Async Codex questions can coexist with ongoing work. Retain only the
// identifiers of live requests, never their prompts or answers.
#[derive(Default)]
struct CodexQuestions(std::collections::HashSet<(String, usize)>);

impl CodexQuestions {
    fn observe(&mut self, record: &Value) {
        const TOOL: &str = "request_user_input_async";
        let m = &record["payload"];
        if record["type"] == "event_msg"
            && matches!(
                m["type"].as_str(),
                Some("turn_aborted" | "task_complete" | "task_started")
            )
        {
            self.0.clear();
        }
        if record["type"] != "response_item" {
            return;
        }
        let call = m["call_id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256);
        match m["type"].as_str() {
            Some("function_call") if m["name"] == TOOL => {
                let Some(id) = call else { return };
                let Some(args) = m["arguments"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                else {
                    return;
                };
                if let Some(items) = args["questions"].as_array() {
                    for index in 0..items.len().min(64) {
                        if self.0.len() >= 256 {
                            break;
                        }
                        self.0.insert((id.to_owned(), index));
                    }
                }
            }
            Some("function_call_output") if !self.0.is_empty() => {
                if let Some(id) = call
                    && self.0.iter().any(|(key, _)| key == id)
                    && !m["output"]
                        .as_str()
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .is_some_and(|v| v["accepted"] == true)
                {
                    self.0.retain(|(key, _)| key != id);
                }
            }
            Some("message") if m["role"] == "user" && !self.0.is_empty() => {
                for block in m["content"].as_array().into_iter().flatten() {
                    if block["type"] != "input_text" {
                        continue;
                    }
                    let Some(body) = block["text"]
                        .as_str()
                        .map(str::trim)
                        .and_then(|s| s.strip_prefix("<send_user_message_question_reply>"))
                        .and_then(|s| s.strip_suffix("</send_user_message_question_reply>"))
                    else {
                        continue;
                    };
                    let Ok(replies) = serde_json::from_str::<Vec<Value>>(body) else {
                        continue;
                    };
                    for reply in replies {
                        if let Some((tool, id, index)) = reply["questionItemId"]
                            .as_str()
                            .and_then(|s| serde_json::from_str::<(String, String, usize)>(s).ok())
                            && tool == TOOL
                        {
                            self.0.remove(&(id, index));
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn text(v: &Value) -> bool {
    v.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn blocks(v: &Value, kind: &str) -> bool {
    v.as_array()
        .is_some_and(|a| a.iter().any(|b| b["type"] == kind && text(&b["text"])))
}

#[derive(Debug, PartialEq)]
enum Author {
    User,
    Assistant(Option<String>),
}

fn codex_message(v: &Value) -> Option<Author> {
    let m = &v["payload"];
    if v["type"] != "response_item" || m["type"] != "message" {
        return None;
    }
    match m["role"].as_str()? {
        "assistant" if blocks(&m["content"], "output_text") => {
            Some(Author::Assistant(m["id"].as_str().map(str::to_owned)))
        }
        "user"
            if blocks(&m["content"], "input_text")
                && !codex::is_environment_snapshot_message(m.as_object()?) =>
        {
            Some(Author::User)
        }
        _ => None,
    }
}

fn claude_message(v: &Value) -> Option<Author> {
    let m = &v["message"];
    if v["isSidechain"] == true
        || v["isMeta"] == true
        || v["type"] != m["role"]
        || !(text(&m["content"]) || blocks(&m["content"], "text"))
    {
        return None;
    }
    match m["role"].as_str()? {
        "assistant" => Some(Author::Assistant(v["uuid"].as_str().map(str::to_owned))),
        "user" => Some(Author::User),
        _ => None,
    }
}

fn agy_message(v: &Value) -> Option<Author> {
    if v["status"] != "DONE" {
        return None;
    }
    match v["type"].as_str()? {
        "PLANNER_RESPONSE" | "CORTEX_STEP_TYPE_PLANNER_RESPONSE"
            if v["source"] == "MODEL" && text(&v["content"]) =>
        {
            Some(Author::Assistant(
                v["step_index"].as_u64().map(|n| n.to_string()),
            ))
        }
        "USER_INPUT" | "CORTEX_STEP_TYPE_USER_INPUT"
            if v["source"] == "USER_EXPLICIT" && (text(&v["content"]) || text(&v["text"])) =>
        {
            Some(Author::User)
        }
        _ => None,
    }
}

impl AssistantMessages {
    /// Observe one local terminal. A resumed conversation starts at its current end.
    pub fn open(
        kind: &str,
        pid: u32,
        project: &Path,
        session: Option<&str>,
        resumed: bool,
    ) -> Result<Self> {
        let (file, id, identify): (File, String, Identify) = match kind {
            "codex" => {
                let (file, id) = codex::message_file(pid, session)?;
                (file, id, codex_message)
            }
            "claude" => {
                let id = session.ok_or("missing session")?;
                (
                    claude::message_file(project, id)?,
                    id.to_owned(),
                    claude_message,
                )
            }
            "antigravity" => {
                let id = session.ok_or("missing session")?;
                (antigravity::message_file(id)?, id.to_owned(), agy_message)
            }
            _ => return Err("unsupported terminal".into()),
        };
        let mut observer = Self {
            session: id,
            input: BufReader::new(file),
            identify,
            last: None,
            timestamp: None,
            skipping: false,
            turn_policy: None,
            questions: (kind == "codex").then(CodexQuestions::default),
        };
        if resumed {
            observer.read_tail()?;
        } else {
            observer.input.rewind()?;
        }
        Ok(observer)
    }

    /// The timestamp supplied by the last authored record, when present.
    pub fn last_message_time(&self) -> Option<&str> {
        self.timestamp.as_deref()
    }

    // Stay at the original end for live observation. Historical IDs never emit notifications.
    fn read_tail(&mut self) -> Result<()> {
        let end = self.input.seek(SeekFrom::End(0))?;
        let start = end.saturating_sub(LIMIT);
        self.input.seek(SeekFrom::Start(start))?;
        let mut tail = vec![0; (end - start) as usize];
        self.input.read_exact(&mut tail)?;
        // Retry an unfinished record when its newline arrives.
        if !tail.is_empty() && !tail.ends_with(b"\n") {
            match tail.iter().rposition(|b| *b == b'\n') {
                Some(index) => {
                    self.input.seek(SeekFrom::Start(start + index as u64 + 1))?;
                }
                None if start == 0 => self.input.rewind()?,
                None => self.skipping = true,
            }
        }
        let mut lines = tail.split_inclusive(|b| *b == b'\n');
        if start != 0 {
            lines.next();
        }
        // A turn's policy usually precedes its final message. Find each independently.
        let mut found_message = false;
        for line in lines.rev() {
            if !line.ends_with(b"\n") {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            if self.questions.is_some() && self.turn_policy.is_none() {
                self.turn_policy = CodexTurnPolicy::decode(&v);
            }
            if !found_message && let Some(author) = (self.identify)(&v) {
                found_message = true;
                self.observe_time(&v);
                if let Author::Assistant(id) = author {
                    self.last = id;
                }
            }
            if found_message && (self.questions.is_none() || self.turn_policy.is_some()) {
                break;
            }
        }
        Ok(())
    }

    fn observe_time(&mut self, v: &Value) {
        self.timestamp = v["timestamp"]
            .as_str()
            .or_else(|| v["created_at"].as_str())
            .filter(|s| s.len() <= 64)
            .map(str::to_owned);
    }

    pub fn session_id(&self) -> &str {
        &self.session
    }

    /// Whether a live asynchronous request still has unanswered questions.
    pub fn needs_input(&self) -> bool {
        self.questions.as_ref().is_some_and(|q| !q.0.is_empty())
    }

    /// Consume the latest Codex turn policy, including the initial report on resume.
    pub fn take_turn_policy(&mut self) -> Option<CodexTurnPolicy> {
        self.turn_policy.take()
    }

    /// Return the most recent new message ID. A partial write waits for its newline.
    pub fn poll(&mut self) -> Result<Option<&str>> {
        let mut changed = false;
        let mut line = Vec::new();
        let mut consumed = 0;
        while consumed < LIMIT {
            line.clear();
            let n = (&mut self.input)
                .take(LIMIT + 1)
                .read_until(b'\n', &mut line)?;
            if n == 0 {
                break;
            }
            consumed += n as u64;
            if self.skipping || n as u64 > LIMIT {
                self.skipping = line.last() != Some(&b'\n');
                continue;
            }
            if line.last() != Some(&b'\n') {
                self.input.seek_relative(-(n as i64))?;
                break;
            }
            let Ok(record) = serde_json::from_slice(&line) else {
                continue;
            };
            if let Some(questions) = &mut self.questions {
                questions.observe(&record);
                if let Some(policy) = CodexTurnPolicy::decode(&record) {
                    self.turn_policy = Some(policy);
                }
            }
            let Some(author) = (self.identify)(&record) else {
                continue;
            };
            self.observe_time(&record);
            if let Author::Assistant(Some(id)) = author
                && !id.is_empty()
                && self.last.as_ref() != Some(&id)
            {
                self.last = Some(id);
                changed = true;
            }
        }
        Ok(if changed { self.last.as_deref() } else { None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn async_questions_ignore_unrelated_records_and_clear_on_failure_or_cancel() {
        let mut pending = CodexQuestions::default();
        let request = json!({"type":"response_item","payload":{
            "type":"function_call","name":"request_user_input_async","call_id":"call_a",
            "arguments":r#"{"questions":[{"title":"Choose"}]}"#
        }});
        let failed = |id: &str| {
            json!({"type":"response_item","payload":{
                "type":"function_call_output","call_id":id,"output":r#"{"accepted":false}"#
            }})
        };
        pending.observe(&request);
        pending.observe(&failed("call_b"));
        assert_eq!(pending.0.len(), 1);
        pending.observe(&failed("call_a"));
        assert!(pending.0.is_empty());
        for event in ["turn_aborted", "task_complete", "task_started"] {
            pending.observe(&request);
            pending.observe(&json!({"type":"event_msg","payload":{"type":event}}));
            assert!(pending.0.is_empty());
        }
    }

    #[test]
    fn resumed_codex_reads_latest_turn_then_replaces_it_on_new_input() {
        use std::io::Write;
        let mut writer = tempfile::NamedTempFile::new().unwrap();
        let mut reader = AssistantMessages {
            session: String::new(),
            input: BufReader::new(writer.reopen().unwrap()),
            identify: codex_message,
            timestamp: None,
            last: None,
            skipping: false,
            turn_policy: None,
            questions: Some(CodexQuestions::default()),
        };
        for mode in ["never", "on-request"] {
            writeln!(writer, "{}", json!({"type":"turn_context","payload":{"approval_policy":mode}})).unwrap();
        }
        reader.read_tail().unwrap();
        let initial = reader.take_turn_policy().unwrap();
        assert_eq!(initial.known_approval(), Some("on-request"));
        assert!(reader.take_turn_policy().is_none());
        writeln!(writer, "{}", json!({"type":"turn_context","payload":{"sandbox_policy":{"network_access":false}}})).unwrap();
        reader.poll().unwrap();
        let next = reader.take_turn_policy().unwrap();
        assert_eq!(next.network_access, Some(false));
        assert_eq!(next.approval, None);
    }

    #[test]
    fn complete_records_only_and_recovery_after_oversized_input() {
        use std::{fs, io::Write};
        let path = std::env::temp_dir().join(format!("harnium-message-{}", std::process::id()));
        let mut writer = File::create_new(&path).unwrap();
        let input = BufReader::new(File::open(&path).unwrap());
        fs::remove_file(path).unwrap();
        let mut reader = AssistantMessages {
            session: String::new(),
            input,
            identify: agy_message,
            timestamp: None,
            last: None,
            skipping: false,
            turn_policy: None,
            questions: None,
        };
        let row = |i: u32| json!({"type":"PLANNER_RESPONSE","source":"MODEL","step_index":i,"status":"DONE","content":"answer"});
        let mut previous = row(3);
        previous["created_at"] = json!("2026-01-02T03:04:01Z");
        writeln!(writer, "{previous}").unwrap();
        writeln!(writer, "{{\"type\":\"TOOL_CALL\"}}").unwrap();
        write!(writer, "{}", row(4)).unwrap();
        reader.read_tail().unwrap();
        assert_eq!(reader.last_message_time(), Some("2026-01-02T03:04:01Z"));
        assert_eq!(reader.poll().unwrap(), None);
        writeln!(writer).unwrap();
        assert_eq!(reader.poll().unwrap(), Some("4"));
        writeln!(writer, "{}", row(4)).unwrap();
        assert_eq!(reader.poll().unwrap(), None);
        writer.write_all(&vec![b'x'; 4 * 1024 * 1024 + 1]).unwrap();
        writeln!(writer, "{}\n{}", row(5), row(6)).unwrap();
        assert_eq!(reader.poll().unwrap(), None);
        assert_eq!(reader.poll().unwrap(), Some("6"));
        assert_eq!(reader.poll().unwrap(), None);
    }

    #[test]
    fn user_messages_exclude_context_and_tool_results() {
        let mut c = json!({"type":"response_item","payload":{"role":"user","type":"message","content":[{"type":"input_text","text":"hello"}]}});
        assert_eq!(codex_message(&c), Some(Author::User));
        c["payload"]["content"][0]["text"] =
            json!("<environment_context>metadata</environment_context>");
        assert_eq!(codex_message(&c), None);
        let mut m = json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":"hello"}]}});
        assert_eq!(claude_message(&m), Some(Author::User));
        m["isMeta"] = json!(true);
        assert_eq!(claude_message(&m), None);
        m["isMeta"] = json!(false);
        m["message"]["content"][0]["type"] = json!("tool_result");
        assert_eq!(claude_message(&m), None);
        let mut a =
            json!({"type":"USER_INPUT","source":"USER_EXPLICIT","status":"DONE","content":"hello"});
        assert_eq!(agy_message(&a), Some(Author::User));
        a["source"] = json!("SYSTEM");
        assert_eq!(agy_message(&a), None);
    }

    #[test]
    fn only_authored_text_counts() {
        let mut c = json!({"type":"response_item","payload":{"role":"assistant","type":"message","phase":"commentary","id":"c","content":[{"type":"output_text","text":"ok"}]}});
        assert_eq!(codex_message(&c), Some(Author::Assistant(Some("c".into()))));
        c["type"] = json!("event_msg");
        assert!(codex_message(&c).is_none());
        let mut a = json!({"type":"PLANNER_RESPONSE","source":"MODEL","step_index":9,"status":"DONE","content":"answer"});
        assert_eq!(agy_message(&a), Some(Author::Assistant(Some("9".into()))));
        a["content"] = json!("");
        a["thinking"] = json!("private");
        assert!(agy_message(&a).is_none());
        let mut m = json!({"type":"assistant","uuid":"u","message":{"role":"assistant","content":[{"type":"text","text":"yes"}]}});
        assert_eq!(
            claude_message(&m),
            Some(Author::Assistant(Some("u".into())))
        );
        m["message"]["content"][0]["type"] = json!("tool_use");
        assert!(claude_message(&m).is_none());
    }
}
