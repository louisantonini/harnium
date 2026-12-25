//! Identity-only observation of persisted assistant text. No terminal output or history replay.
use crate::core::Result;
use crate::harnesses::{antigravity, claude, codex};
use serde_json::Value;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

pub struct AssistantMessages {
    session: String,
    input: BufReader<File>,
    identify: fn(&Value) -> Option<String>,
    last: Option<String>,
    skipping: bool,
}

fn text(v: &Value) -> bool {
    v.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn blocks(v: &Value, kind: &str) -> bool {
    v.as_array()
        .is_some_and(|a| a.iter().any(|b| b["type"] == kind && text(&b["text"])))
}

fn codex_message(v: &Value) -> Option<String> {
    let m = &v["payload"];
    if v["type"] == "response_item"
        && m["type"] == "message"
        && m["role"] == "assistant"
        && blocks(&m["content"], "output_text")
    {
        return Some(m["id"].as_str()?.to_owned());
    }
    None
}

fn claude_message(v: &Value) -> Option<String> {
    let m = &v["message"];
    if v["type"] == "assistant"
        && m["role"] == "assistant"
        && v["isSidechain"] != true
        && v["isMeta"] != true
        && (text(&m["content"]) || blocks(&m["content"], "text"))
    {
        return Some(v["uuid"].as_str()?.to_owned());
    }
    None
}

fn agy_message(v: &Value) -> Option<String> {
    if matches!(
        v["type"].as_str()?,
        "PLANNER_RESPONSE" | "CORTEX_STEP_TYPE_PLANNER_RESPONSE"
    ) && v["status"] == "DONE"
        && v["source"] == "MODEL"
        && text(&v["content"])
    {
        return Some(v["step_index"].as_u64()?.to_string());
    }
    None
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
        let (file, id, identify): (File, String, fn(&Value) -> Option<String>) = match kind {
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
        let mut input = BufReader::new(file);
        input.seek(if resumed {
            SeekFrom::End(0)
        } else {
            SeekFrom::Start(0)
        })?;
        Ok(Self {
            session: id,
            input,
            identify,
            last: None,
            skipping: false,
        })
    }

    pub fn session_id(&self) -> &str {
        &self.session
    }

    /// Return the most recent new message ID. A partial write waits for its newline.
    pub fn poll(&mut self) -> Result<Option<&str>> {
        const LIMIT: u64 = 4 * 1024 * 1024;
        let mut changed = false;
        let mut line = Vec::new();
        let start = self.input.stream_position()?;
        while self.input.stream_position()? - start < LIMIT {
            let at = self.input.stream_position()?;
            line.clear();
            let n = (&mut self.input)
                .take(LIMIT + 1)
                .read_until(b'\n', &mut line)?;
            if n == 0 {
                break;
            }
            if self.skipping || n as u64 > LIMIT {
                self.skipping = line.last() != Some(&b'\n');
                continue;
            }
            if line.last() != Some(&b'\n') {
                self.input.seek(SeekFrom::Start(at))?;
                break;
            }
            if let Ok(record) = serde_json::from_slice(&line)
                && let Some(id) = (self.identify)(&record)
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
            last: None,
            skipping: false,
        };
        let row = |i: u32| json!({"type":"PLANNER_RESPONSE","source":"MODEL","step_index":i,"status":"DONE","content":"answer"});
        write!(writer, "{}", row(4)).unwrap();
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
    fn only_authored_text_counts() {
        let mut c = json!({"type":"response_item","payload":{"role":"assistant","type":"message","phase":"commentary","id":"c","content":[{"type":"output_text","text":"ok"}]}});
        assert_eq!(codex_message(&c).as_deref(), Some("c"));
        c["type"] = json!("event_msg");
        assert!(codex_message(&c).is_none());
        let mut a = json!({"type":"PLANNER_RESPONSE","source":"MODEL","step_index":9,"status":"DONE","content":"answer"});
        assert_eq!(agy_message(&a).as_deref(), Some("9"));
        a["content"] = json!("");
        a["thinking"] = json!("private");
        assert!(agy_message(&a).is_none());
        let mut m = json!({"type":"assistant","uuid":"u","message":{"role":"assistant","content":[{"type":"text","text":"yes"}]}});
        assert_eq!(claude_message(&m).as_deref(), Some("u"));
        m["message"]["content"][0]["type"] = json!("tool_use");
        assert!(claude_message(&m).is_none());
    }
}
