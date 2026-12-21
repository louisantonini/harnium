use super::control::{IMPLEMENTATION, invoke, target};
use crate::core::{Binding, Output, Result, contract::*};
use crate::harnesses::claude::interfaces::inspector::Inspector;
use clap::ArgMatches;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const DRAFT_SHAPE: Shape =
    Shape::Object(&[("text", Shape::String), ("cursor_offset", Shape::Integer)]);

fn expect_draft_arg() -> clap::Arg {
    option("expect", "CURRENT")
        .required(true)
        .help("Expected current composer draft text (guards against concurrent edits)")
}

fn expect_cursor_arg() -> clap::Arg {
    option("expect-cursor", "UTF16_OFFSET")
        .required(true)
        .value_parser(clap::value_parser!(usize))
        .help("Expected current cursor position as a UTF-16 code unit offset")
}

pub const CURSOR: Binding = Binding::new(
    "draft.cursor",
    "Move the cursor within a matching draft without submitting",
    "Claude TUI composer · onChangeCursorOffset",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime draft cursor",
    args: || {
        let mut args = target();
        args.extend([
            option("offset", "UTF16_OFFSET")
                .required(true)
                .value_parser(clap::value_parser!(usize))
                .help("Target cursor position as a UTF-16 code unit offset in the composer text"),
            expect_draft_arg(),
            expect_cursor_arg(),
        ]);
        args
    },
    effect: Effect::Edit,
    response: Response::Json(DRAFT_SHAPE),
});

pub const INSERT: Binding = Binding::new(
    "draft.insert",
    "Insert text at the cursor within a matching draft without submitting",
    "Claude TUI composer · onChange and onChangeCursorOffset",
    IMPLEMENTATION,
)
.bind(Contract {
    path: "runtime draft insert",
    args: || {
        let mut args = target();
        args.extend([
            option("text", "TEXT")
                .required(true)
                .help("Text to insert at the current cursor offset (does not submit)"),
            expect_draft_arg(),
            expect_cursor_arg(),
        ]);
        args
    },
    effect: Effect::Edit,
    response: Response::Json(DRAFT_SHAPE),
});

pub fn handles(op: &Binding) -> bool {
    op.name == CURSOR.name || op.name == INSERT.name
}

pub fn utf16_to_byte_index(text: &str, utf16_offset: usize) -> Result<usize> {
    let mut units = 0;
    for (byte_idx, ch) in text.char_indices() {
        if units == utf16_offset {
            return Ok(byte_idx);
        }
        units += ch.len_utf16();
        if units > utf16_offset {
            return Err("cursor offset splits UTF-16 surrogate pair".into());
        }
    }
    if units == utf16_offset {
        Ok(text.len())
    } else {
        Err("cursor offset out of range".into())
    }
}

pub fn insert_at_utf16(expected: &str, cursor: usize, insertion: &str) -> Result<(String, usize)> {
    let byte_idx = utf16_to_byte_index(expected, cursor)?;
    let next_cursor = cursor
        .checked_add(insertion.encode_utf16().count())
        .ok_or("cursor offset overflow")?;
    let mut next = String::with_capacity(expected.len() + insertion.len());
    next.push_str(&expected[..byte_idx]);
    next.push_str(insertion);
    next.push_str(&expected[byte_idx..]);
    Ok((next, next_cursor))
}

pub fn confirm_draft(conn: &mut Inspector, text: &str, cursor_offset: usize) -> Result<Value> {
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        let snapshot = conn.read(include_str!("draft.js"))?;
        if snapshot["text"] == text && snapshot["cursor_offset"] == cursor_offset {
            return Ok(snapshot);
        }
        if Instant::now() >= until {
            return Err("draft change unconfirmed".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn execute(
    conn: &mut Inspector,
    op: &Binding,
    script: &str,
    options: &ArgMatches,
) -> Result<Output> {
    if op.name == CURSOR.name {
        let expected = options
            .get_one::<String>("expect")
            .ok_or("missing expect")?;
        let expected_cursor = *options
            .get_one::<usize>("expect-cursor")
            .ok_or("missing expect-cursor")?;
        let offset = *options.get_one::<usize>("offset").ok_or("missing offset")?;
        utf16_to_byte_index(expected, expected_cursor)?;
        utf16_to_byte_index(expected, offset)?;
        let edit = invoke(
            conn,
            script,
            json!({
                "kind": "cursor",
                "expected": expected,
                "expectedCursor": expected_cursor,
                "cursor": offset,
            }),
            true,
        )?;
        if edit["edited"] != true {
            return Err("draft change unconfirmed".into());
        }
        return confirm_draft(conn, expected, offset).map(Output::Json);
    }
    if op.name == INSERT.name {
        let insertion = options.get_one::<String>("text").ok_or("missing text")?;
        let expected = options
            .get_one::<String>("expect")
            .ok_or("missing expect")?;
        let expected_cursor = *options
            .get_one::<usize>("expect-cursor")
            .ok_or("missing expect-cursor")?;
        let (next_text, next_cursor) = insert_at_utf16(expected, expected_cursor, insertion)?;
        let edit = invoke(
            conn,
            script,
            json!({
                "kind": "edit",
                "text": next_text,
                "expected": expected,
                "expectedCursor": expected_cursor,
                "cursor": next_cursor,
            }),
            true,
        )?;
        if edit["edited"] != true {
            return Err("draft change unconfirmed".into());
        }
        return confirm_draft(conn, &next_text, next_cursor).map(Output::Json);
    }
    Err("unsupported draft operation".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_boundaries_accept_valid_and_reject_invalid() {
        assert_eq!(utf16_to_byte_index("", 0).unwrap(), 0);
        assert!(utf16_to_byte_index("", 1).is_err());

        assert_eq!(utf16_to_byte_index("café", 0).unwrap(), 0);
        assert_eq!(utf16_to_byte_index("café", 3).unwrap(), 3);
        assert_eq!(utf16_to_byte_index("café", 4).unwrap(), "café".len());
        assert!(utf16_to_byte_index("café", 5).is_err());

        let emoji = "a🎨b";
        assert_eq!(utf16_to_byte_index(emoji, 0).unwrap(), 0);
        assert_eq!(utf16_to_byte_index(emoji, 1).unwrap(), 1);
        assert!(utf16_to_byte_index(emoji, 2).is_err());
        assert_eq!(utf16_to_byte_index(emoji, 3).unwrap(), 1 + '🎨'.len_utf8());
        assert_eq!(utf16_to_byte_index(emoji, 4).unwrap(), emoji.len());
        assert!(utf16_to_byte_index(emoji, 5).is_err());
    }

    #[test]
    fn cursor_contract_validates_typed_offsets() {
        let parser = CURSOR.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime draft cursor",
                    "--socket",
                    "/tmp/s",
                    "--offset",
                    "2",
                    "--expect",
                    "ab",
                    "--expect-cursor",
                    "0",
                ])
                .is_ok()
        );
        for bad in ["-1", "1.5", "abc", ""] {
            assert!(
                parser
                    .clone()
                    .try_get_matches_from([
                        "runtime draft cursor",
                        "--socket",
                        "/tmp/s",
                        "--offset",
                        bad,
                        "--expect",
                        "ab",
                        "--expect-cursor",
                        "0",
                    ])
                    .is_err()
            );
            assert!(
                parser
                    .clone()
                    .try_get_matches_from([
                        "runtime draft cursor",
                        "--socket",
                        "/tmp/s",
                        "--offset",
                        "0",
                        "--expect",
                        "ab",
                        "--expect-cursor",
                        bad,
                    ])
                    .is_err()
            );
        }
    }

    #[test]
    fn insert_at_utf16_handles_emoji_boundaries() {
        assert_eq!(
            insert_at_utf16("a🎨é", 0, "🚀").unwrap(),
            ("🚀a🎨é".to_owned(), 2)
        );
        assert_eq!(
            insert_at_utf16("a🎨é", 1, "X").unwrap(),
            ("aX🎨é".to_owned(), 2)
        );
        assert_eq!(
            insert_at_utf16("a🎨é", 3, "🚀").unwrap(),
            ("a🎨🚀é".to_owned(), 5)
        );
        assert_eq!(
            insert_at_utf16("a🎨é", 4, "!").unwrap(),
            ("a🎨é!".to_owned(), 5)
        );
        assert_eq!(
            insert_at_utf16("a🎨é", 3, "").unwrap(),
            ("a🎨é".to_owned(), 3)
        );
        assert!(insert_at_utf16("a🎨é", 2, "X").is_err());
        assert!(insert_at_utf16("a🎨é", 5, "X").is_err());
    }

    #[test]
    fn insert_contract_validates_typed_cursor() {
        let parser = INSERT.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "runtime draft insert",
                    "--socket",
                    "/tmp/s",
                    "--text",
                    "hi",
                    "--expect",
                    "ab",
                    "--expect-cursor",
                    "1",
                ])
                .is_ok()
        );
        for bad in ["-1", "1.5", "abc", ""] {
            assert!(
                parser
                    .clone()
                    .try_get_matches_from([
                        "runtime draft insert",
                        "--socket",
                        "/tmp/s",
                        "--text",
                        "hi",
                        "--expect",
                        "ab",
                        "--expect-cursor",
                        bad,
                    ])
                    .is_err()
            );
        }
    }
}
