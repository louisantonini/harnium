//! Program Status Protocol, OSC 7501. Only execution state is retained.
//! https://www.superlogical.com/rex/docs/build/program-status
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use std::collections::VecDeque;

const REPLY: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";
const MAX_RECORDS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Working,
    Blocked,
    Stopped,
}

#[derive(Default)]
pub struct ProgramStatus {
    records: VecDeque<(String, State)>,
}

fn valid_id(id: &str) -> bool {
    id.len() <= 128
        && id.split('/').count() <= 8
        && id.split('/').all(|segment| {
            (1..=32).contains(&segment.len())
                && segment
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.+-".contains(&c))
        })
}

fn valid_text(value: &str, max: usize) -> bool {
    value.len() <= max.div_ceil(3) * 4
        && STANDARD
            .decode(value)
            .or_else(|_| STANDARD_NO_PAD.decode(value))
            .is_ok_and(|bytes| {
                bytes.len() <= max
                    && std::str::from_utf8(&bytes).is_ok_and(|s| !s.chars().any(char::is_control))
            })
}

impl ProgramStatus {
    pub fn flags(&self) -> Option<(bool, bool)> {
        if self.records.is_empty() {
            return None;
        }
        let has = |s| self.records.iter().any(|(_, state)| *state == s);
        Some((has(State::Working), has(State::Blocked)))
    }

    pub fn prompt(&mut self) {
        self.records.retain(|(_, state)| *state == State::Stopped);
    }

    pub fn receive(&mut self, data: &[u8], reply: &mut Vec<u8>) {
        if data.len() > 4096 {
            return;
        }
        let Some(body) = data.strip_prefix(b"\x1b]7501;").and_then(|b| {
            b.strip_suffix(b"\x1b\\")
                .or_else(|| b.strip_suffix(b"\x07"))
        }) else {
            return;
        };
        if body == b"?" {
            reply.extend_from_slice(REPLY);
            return;
        }
        let Ok(body) = std::str::from_utf8(body) else {
            return;
        };
        let mut id = None;
        let mut state = "";
        for pair in body.split(':') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim_ascii(), value.trim_ascii());
            if key.len() > 16 {
                return;
            }
            if !key.bytes().all(|c| c.is_ascii_lowercase()) {
                continue;
            }
            if !value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.,+/=-".contains(&c))
            {
                if matches!(key, "id" | "msg" | "title") {
                    return;
                }
                continue;
            }
            match key {
                "state" => state = value,
                "id" if !valid_id(value) => return,
                "id" => id = Some(value),
                "msg" if !valid_text(value, 2048) => return,
                "title" if !valid_text(value, 192) => return,
                "app" if value.len() > 32 => return,
                _ => (),
            }
        }
        let id = id.unwrap_or("");
        let state = match state {
            "working" => State::Working,
            "blocked" => State::Blocked,
            "idle" | "done" | "error" => State::Stopped,
            "clear" => {
                self.records.retain(|(key, _)| {
                    !id.is_empty()
                        && key != id
                        && !key.strip_prefix(id).is_some_and(|s| s.starts_with('/'))
                });
                return;
            }
            _ => return,
        };
        self.records.retain(|(key, _)| key != id);
        if self.records.len() == MAX_RECORDS {
            self.records.pop_front();
        }
        self.records.push_back((id.to_owned(), state));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{Screen, Size};

    #[test]
    fn detection_and_native_reports_survive_chunk_boundaries() {
        let mut s = Screen::new(Size(80, 24));
        let mut replies = vec![];
        for byte in b"\x1b]7501;?\x07\x1b]7501;state=working:app=claude-code\x07\x1b]7501;state=blocked:app=codex:kind=permission:id=startup/trust\x1b\\" {
            let (text, reply)=s.feed(&[*byte]);
            assert!(text.is_empty());
            replies.extend(reply);
        }
        assert_eq!(replies, REPLY);
        assert_eq!(s.status.flags(), Some((true, true)));
        s.feed(b"\x1b]7501;state=clear:id=start\x07");
        assert_eq!(s.status.flags(), Some((true, true)));
        s.feed(b"\x1b]7501;state=clear:id=startup\x07");
        assert_eq!(s.status.flags(), Some((true, false)));
        s.feed(b"\x1b]7501;state=done\x07");
        assert_eq!(s.status.flags(), Some((false, false)));
        s.feed(b"\x1b]7501;state=clear\x07");
        assert_eq!(s.status.flags(), None);
    }

    #[test]
    fn invalid_reports_never_overwrite_existing_state() {
        let mut s = Screen::new(Size(80, 24));
        s.feed(
            b"\x1b]7501;state=blocked:kind=auth:app=antigravity:msg=U2lnbiBpbiByZXF1aXJlZA==\x07",
        );
        for bad in [
            "state=unknown",
            "state=clear:id=bad//path",
            "state=idle:msg=Cg==",
            "state=idle:title=%%%",
            "state=idle:msg=bad=",
        ] {
            s.feed(format!("\x1b]7501;{bad}\x07").as_bytes());
            assert_eq!(s.status.flags(), Some((false, true)));
        }
        s.feed(b"\x1b[?1049h\x1b[?1049l");
        assert_eq!(s.status.flags(), Some((false, true)));
        s.feed(b"\x1b]133;A\x07");
        assert_eq!(s.status.flags(), None);
        s.feed(b"\x1b]7501;state=idle:state=working\x07\x1bc");
        assert_eq!(s.status.flags(), None);
    }
}
