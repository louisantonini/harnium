//! Explicit subscriptions to already-loaded Codex threads and their replayed server requests.
use crate::harnesses::codex::interfaces::{
    app_server::RequestId as AppRequestId,
    daemon::{DaemonClient, Error, IncomingEvent, Notification, RequestId as DaemonRequestId},
};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::{Duration, Instant};

const FIRST: Duration = Duration::from_millis(1200);
const QUIET: Duration = Duration::from_millis(150);
const MAX_EVENTS: usize = 128;

pub(super) fn parse_id(raw: &str) -> Option<AppRequestId> {
    if raw.starts_with('"') {
        let id: String = serde_json::from_str(raw).ok()?;
        return (!id.trim().is_empty()).then_some(AppRequestId::String(id));
    }
    if let Ok(n) = raw.parse::<i64>()
        && n.to_string() == raw
    {
        return Some(AppRequestId::Integer(n));
    }
    Some(AppRequestId::String(raw.into()))
}

pub(super) fn validate_identifier(value: &str) -> Result<(), &'static str> {
    if value.is_empty() {
        return Err("must not be empty");
    }
    if value != value.trim()
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err("must not contain whitespace or control characters");
    }
    Ok(())
}

pub(super) fn parse_request_id(raw: &str) -> Result<AppRequestId, &'static str> {
    validate_identifier(raw)?;
    parse_id(raw).ok_or("invalid quoted JSON string")
}

pub(super) fn parse_payload_sha256(raw: &str) -> Result<String, &'static str> {
    if raw.len() != 64 || !raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err("must be 64 lowercase hexadecimal characters");
    }
    Ok(raw.to_owned())
}

fn resolution(event: &Notification, thread: &str) -> Result<Option<DaemonRequestId>, Error> {
    if event.method != "serverRequest/resolved" {
        return Ok(None);
    }
    let params = event
        .params
        .as_ref()
        .ok_or_else(|| Error::InvalidMessage("missing resolution parameters".into()))?;
    let owner = params["threadId"]
        .as_str()
        .ok_or_else(|| Error::InvalidMessage("missing resolution thread".into()))?;
    if owner != thread {
        return Ok(None);
    }
    DaemonRequestId::from_json(&params["requestId"])
        .map(Some)
        .ok_or_else(|| Error::InvalidMessage("invalid resolved request ID".into()))
}

// The caller checks the exact active thread and its expected waiting flag before attaching.
pub(super) fn replay<T, E: From<Error>>(
    client: &mut DaemonClient,
    thread: &str,
    mut select: impl FnMut(AppRequestId, &str, Option<&Value>) -> Result<Option<T>, E>,
) -> Result<Vec<T>, E> {
    client.set_buffer_server_requests(true);
    let response = client.request_raw("thread/resume", Some(json!({"threadId":thread})))?;
    if response["thread"]["id"].as_str() != Some(thread) {
        return Err(Error::InvalidMessage("thread/resume identity mismatch".into()).into());
    }
    let mut pending = Vec::new();
    let mut seen = HashSet::new();
    let mut resolved = HashSet::new();
    let deadline = Instant::now() + FIRST + QUIET;
    for _ in 0..MAX_EVENTS {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| Error::InvalidMessage("pending request replay timed out".into()))?;
        let wait = if pending.is_empty() { FIRST } else { QUIET };
        match client.read_incoming(wait.min(remaining))? {
            None if remaining >= wait => {
                return Ok(pending
                    .into_iter()
                    .filter_map(|(id, req)| (!resolved.contains(&id)).then_some(req))
                    .collect());
            }
            None => break,
            Some(IncomingEvent::ServerRequest(req)) => {
                if !seen.insert(req.id.clone()) {
                    return Err(Error::InvalidMessage(
                        "duplicate daemon request ID during replay".into(),
                    )
                    .into());
                }
                if let Some(selected) = select(
                    daemon_to_app_request_id(req.id.clone()),
                    &req.method,
                    req.params.as_ref(),
                )? {
                    pending.push((req.id, selected));
                }
            }
            Some(IncomingEvent::Notification(event)) => {
                if let Some(id) = resolution(&event, thread)? {
                    resolved.insert(id);
                }
            }
        }
    }
    Err(Error::InvalidMessage("incomplete pending request replay".into()).into())
}

// A successful send establishes dispatch. Only a matching notification establishes resolution.
pub(super) fn respond(
    client: &mut DaemonClient,
    thread: &str,
    id: &AppRequestId,
    result: Value,
) -> Result<bool, Error> {
    let id = app_to_daemon_request_id(id);
    client.respond_server_request(&id, result)?;
    let deadline = Instant::now() + Duration::from_millis(1500);
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match client.read_incoming(remaining) {
            Ok(Some(IncomingEvent::Notification(n)))
                if resolution(&n, thread).ok().flatten().as_ref() == Some(&id) =>
            {
                return Ok(true);
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => break,
        }
    }
    Ok(false)
}

pub(super) fn request_id_to_json(id: &AppRequestId) -> Value {
    match id {
        AppRequestId::Integer(n) => Value::from(*n),
        AppRequestId::String(s) => Value::String(s.clone()),
    }
}

fn daemon_to_app_request_id(id: DaemonRequestId) -> AppRequestId {
    match id {
        DaemonRequestId::Integer(n) => AppRequestId::Integer(n),
        DaemonRequestId::String(s) => AppRequestId::String(s),
    }
}

fn app_to_daemon_request_id(id: &AppRequestId) -> DaemonRequestId {
    match id {
        AppRequestId::Integer(n) => DaemonRequestId::Integer(*n),
        AppRequestId::String(s) => DaemonRequestId::String(s.clone()),
    }
}

pub(super) fn request_id_arg() -> clap::Arg {
    crate::core::contract::option("request-id", "ID")
        .required(true)
        .help("Exact JSON-RPC request ID from pending output (integer, string, or quoted JSON string)")
}

pub(super) fn payload_sha256_arg(required: bool) -> clap::Arg {
    crate::core::contract::option("payload-sha256", "SHA256")
        .required(required)
        .help("64-char lowercase hex SHA-256 digest of the canonical request payload to guard against ID reuse")
}

pub(super) fn best_effort_unsubscribe(client: &mut DaemonClient, thread_id: &str) {
    let _ = client.request_raw("thread/unsubscribe", Some(json!({ "threadId": thread_id })));
}

pub(super) fn daemon_metadata(client: &DaemonClient) -> Value {
    let init = client.initialize_response();
    json!({
        "socket": client.socket_path().display().to_string(),
        "version": init.version,
        "user_agent": init.user_agent,
        "codex_home": init.codex_home,
        "platform_family": init.platform_family,
        "platform_os": init.platform_os,
    })
}

/// Minimal FIPS 180-4 SHA-256 (zero external dependencies) for canonical payload digests.
pub(super) fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

#[test]
fn request_ids_keep_wire_type() {
    assert_eq!(parse_id("7"), Some(AppRequestId::Integer(7)));
    assert_eq!(parse_id(r#""7""#), Some(AppRequestId::String("7".into())));
    assert_eq!(parse_id("007"), Some(AppRequestId::String("007".into())));
    assert!(parse_id(r#""unterminated"#).is_none());
}
