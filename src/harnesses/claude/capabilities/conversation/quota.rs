use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};
use clap::Arg;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const INIT_REQUEST_ID: &str = "init-0";
const USAGE_REQUEST_ID: &str = "usage-1";
const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_STDOUT_BYTES: usize = 1024 * 1024;
const MAX_MODEL_SCOPED_ROWS: usize = 64;

const WINDOW_SHAPE: Shape = Shape::Object(&[
    ("utilization_percent", Shape::Nullable(&Shape::Integer)),
    ("resets_at", Shape::Nullable(&Shape::String)),
]);

const MODEL_SCOPED_WINDOW_SHAPE: Shape = Shape::Object(&[
    ("display_name", Shape::String),
    ("utilization_percent", Shape::Nullable(&Shape::Integer)),
    ("resets_at", Shape::Nullable(&Shape::String)),
]);

const EXTRA_USAGE_SHAPE: Shape = Shape::Object(&[
    ("is_enabled", Shape::Boolean),
    ("monthly_limit_cents", Shape::Nullable(&Shape::Integer)),
    ("used_credits_cents", Shape::Nullable(&Shape::Integer)),
    ("utilization_percent", Shape::Nullable(&Shape::Integer)),
    ("currency", Shape::Nullable(&Shape::String)),
]);

const RATE_LIMITS_SHAPE: Shape = Shape::Object(&[
    ("five_hour", Shape::Nullable(&WINDOW_SHAPE)),
    ("seven_day", Shape::Nullable(&WINDOW_SHAPE)),
    ("seven_day_oauth_apps", Shape::Nullable(&WINDOW_SHAPE)),
    ("seven_day_opus", Shape::Nullable(&WINDOW_SHAPE)),
    ("seven_day_sonnet", Shape::Nullable(&WINDOW_SHAPE)),
    ("model_scoped", Shape::Array(&MODEL_SCOPED_WINDOW_SHAPE)),
    ("extra_usage", Shape::Nullable(&EXTRA_USAGE_SHAPE)),
]);

pub const SHAPE: Shape = Shape::Object(&[
    ("subscription_type", Shape::Nullable(&Shape::String)),
    ("rate_limits_available", Shape::Boolean),
    ("rate_limits", Shape::Nullable(&RATE_LIMITS_SHAPE)),
]);

const ROUTES: &[Implementation] = &[Implementation {
    id: "cli",
    interface: "Claude CLI stream-json control request (get_usage)",
    custom: false,
    target: Target::Global(handle),
    tested: None,
}
.tested_on(
    "2.1.332",
    "tests/claude_quota.py",
    "sandboxed non-UI get_usage control request with fake OAuth loopback TLS proxy and no-plan isolation",
)];

fn quota_args() -> Vec<Arg> {
    vec![option("project", "DIR").help("Working directory for the read-only control process")]
}

pub const OPERATION: Operation = Operation::new(
    "usage",
    "[--project DIR]  Read account plan quota and rate-limit utilization via non-UI get_usage control request without running a model turn",
    "@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#Query.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET · claude -p --input-format stream-json --output-format stream-json (get_usage)",
    ROUTES,
)
.bind(Contract::read("cli account usage", quota_args, SHAPE));

fn parse_args(args: &[String]) -> Result<Option<PathBuf>> {
    let mut project: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--project" {
            if project.is_some() {
                return Err("duplicate --project option".into());
            }
            i += 1;
            let value = args.get(i).ok_or("missing value for --project")?;
            project = Some(value.clone());
        } else if let Some(value) = arg.strip_prefix("--project=") {
            if project.is_some() {
                return Err("duplicate --project option".into());
            }
            project = Some(value.to_owned());
        } else if arg.starts_with('-') {
            return Err(format!("unexpected option {arg:?}").into());
        } else {
            return Err(format!("unexpected argument {arg:?}").into());
        }
        i += 1;
    }

    match project {
        None => Ok(None),
        Some(raw) => validate_project_dir(&raw).map(Some),
    }
}

fn validate_project_dir(raw: &str) -> Result<PathBuf> {
    if raw.is_empty() || raw.contains('\0') || raw.chars().any(char::is_control) {
        return Err("invalid --project path".into());
    }
    let canonical = Path::new(raw)
        .canonicalize()
        .map_err(|_| "invalid --project directory: path does not exist")?;
    if !canonical.is_dir() {
        return Err("invalid --project directory: not a directory".into());
    }
    Ok(canonical)
}

pub fn handle(args: &[String]) -> Result<Output> {
    let project = parse_args(args)?;
    let mut cmd = Command::new(super::super::super::NAME);
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--setting-sources",
        "",
        "--settings",
        "{}",
        "--tools",
        "",
    ])
    .env("DISABLE_AUTOUPDATER", "1")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    if let Some(dir) = &project {
        cmd.current_dir(dir);
    }

    let raw_lines = run_get_usage(cmd, TIMEOUT)?;
    let response = extract_usage_response(&raw_lines)?;
    let normalized = validate_and_project(response)?;
    Ok(Output::Json(normalized))
}

fn control_payload() -> String {
    let init = json!({
        "type": "control_request",
        "request_id": INIT_REQUEST_ID,
        "request": { "subtype": "initialize" }
    });
    let usage = json!({
        "type": "control_request",
        "request_id": USAGE_REQUEST_ID,
        "request": { "subtype": "get_usage", "skip_behaviors": true }
    });
    format!("{init}\n{usage}\n")
}

fn read_bounded_lines<R: Read>(reader: R, max_bytes: usize) -> std::io::Result<Vec<String>> {
    let mut limited = BufReader::new(reader.take((max_bytes + 1) as u64));
    let mut lines = Vec::new();
    let mut total = 0usize;
    loop {
        let mut line = String::new();
        let n = limited.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        total += n;
        if total > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "output exceeded size limit",
            ));
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            lines.push(trimmed.to_owned());
        }
    }
    Ok(lines)
}

fn run_get_usage(mut cmd: Command, timeout: Duration) -> Result<Vec<String>> {
    let mut child = cmd
        .spawn()
        .map_err(|_| "failed to spawn claude for get_usage")?;
    let deadline = std::time::Instant::now() + timeout;
    let result = (|| -> Result<Vec<String>> {
        child
            .stdin
            .take()
            .ok_or("missing child stdin")?
            .write_all(control_payload().as_bytes())
            .map_err(|_| "failed to send get_usage control request")?;
        let stdout = child.stdout.take().ok_or("missing child stdout")?;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(read_bounded_lines(stdout, MAX_STDOUT_BYTES));
        });
        let lines = rx
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .map_err(|_| "claude get_usage timed out")?
            .map_err(|_| "claude get_usage output exceeded limits or was invalid")?;
        loop {
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Err("claude get_usage exited with non-zero status".into());
                }
                return Ok(lines);
            }
            if std::time::Instant::now() >= deadline {
                return Err("claude get_usage timed out".into());
            }
            thread::sleep(Duration::from_millis(10));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn extract_usage_response(lines: &[String]) -> Result<Value> {
    let mut initialized = false;
    let mut usage_response: Option<Value> = None;

    for line in lines {
        let msg: Value =
            serde_json::from_str(line).map_err(|_| "claude get_usage emitted invalid JSON line")?;
        let Some(msg_type) = msg.get("type").and_then(Value::as_str) else {
            return Err("claude get_usage emitted message without string type".into());
        };
        if msg_type != "control_response" {
            continue;
        }
        let resp = msg
            .get("response")
            .and_then(Value::as_object)
            .ok_or("control_response missing response object")?;
        let req_id = resp
            .get("request_id")
            .and_then(Value::as_str)
            .ok_or("control_response missing request_id")?;
        let subtype = resp
            .get("subtype")
            .and_then(Value::as_str)
            .ok_or("control_response missing subtype")?;

        if req_id == INIT_REQUEST_ID {
            if subtype == "error" {
                return Err("claude get_usage initialization failed".into());
            }
            if initialized || subtype != "success" {
                return Err("unexpected initialize response subtype".into());
            }
            initialized = true;
            continue;
        }

        if req_id == USAGE_REQUEST_ID {
            if usage_response.is_some() {
                return Err("duplicate get_usage control_response".into());
            }
            match subtype {
                "success" => {
                    let payload = resp
                        .get("response")
                        .cloned()
                        .ok_or("get_usage control_response missing response payload")?;
                    usage_response = Some(payload);
                }
                "error" => {
                    return Err("claude get_usage request failed".into());
                }
                _ => return Err("unexpected get_usage response subtype".into()),
            }
        }
    }

    if !initialized {
        return Err("missing initialize response".into());
    }
    usage_response.ok_or_else(|| "missing get_usage control_response".into())
}

fn validate_optional_safe_label(
    value: Option<&Value>,
    field: &str,
    max_len: usize,
) -> Result<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.is_empty() || s.len() > max_len || s.trim() != s || s.chars().any(char::is_control)
            {
                return Err(format!("invalid {field}").into());
            }
            Ok(Some(s.clone()))
        }
        Some(_) => Err(format!("invalid {field} type").into()),
    }
}

fn validate_optional_timestamp(value: Option<&Value>, field: &str) -> Result<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.is_empty()
                || s.len() > 64
                || s.trim() != s
                || s.chars().any(|c| c.is_control() || c.is_whitespace())
                || !s.contains('T')
            {
                return Err(format!("invalid {field} timestamp").into());
            }
            Ok(Some(s.clone()))
        }
        Some(_) => Err(format!("invalid {field} timestamp type").into()),
    }
}

fn validate_optional_percent(value: Option<&Value>, field: &str, max: f64) -> Result<Option<i64>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let Some(n) = v.as_f64() else {
                return Err(format!("invalid {field} type").into());
            };
            if !n.is_finite() || n < 0.0 || n > max {
                return Err(format!("invalid {field} range").into());
            }
            Ok(Some(n.round() as i64))
        }
    }
}

fn validate_optional_cents(value: Option<&Value>, field: &str) -> Result<Option<i64>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let Some(n) = v.as_f64() else {
                return Err(format!("invalid {field} type").into());
            };
            if !n.is_finite() || n < 0.0 || n > (i64::MAX as f64) {
                return Err(format!("invalid {field} value").into());
            }
            Ok(Some(n.round() as i64))
        }
    }
}

fn project_window(value: Option<&Value>, name: &str) -> Result<Value> {
    let Some(val) = value else {
        return Ok(Value::Null);
    };
    if val.is_null() {
        return Ok(Value::Null);
    }
    let obj = val
        .as_object()
        .ok_or_else(|| format!("invalid {name} window object"))?;
    let utilization = validate_optional_percent(
        obj.get("utilization"),
        &format!("{name}.utilization"),
        100.0,
    )?;
    let resets_at =
        validate_optional_timestamp(obj.get("resets_at"), &format!("{name}.resets_at"))?;
    Ok(json!({
        "utilization_percent": utilization,
        "resets_at": resets_at,
    }))
}

fn project_model_scoped(value: Option<&Value>) -> Result<Value> {
    let Some(val) = value else {
        return Ok(Value::Array(Vec::new()));
    };
    if val.is_null() {
        return Ok(Value::Array(Vec::new()));
    }
    let arr = val.as_array().ok_or("invalid model_scoped array")?;
    if arr.len() > MAX_MODEL_SCOPED_ROWS {
        return Err("too many model_scoped rows".into());
    }
    let mut rows = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| format!("invalid model_scoped[{idx}] object"))?;
        let display_name = validate_optional_safe_label(
            obj.get("display_name"),
            &format!("model_scoped[{idx}].display_name"),
            128,
        )?
        .ok_or_else(|| format!("missing model_scoped[{idx}].display_name"))?;
        let utilization = validate_optional_percent(
            obj.get("utilization"),
            &format!("model_scoped[{idx}].utilization"),
            100.0,
        )?;
        let resets_at = validate_optional_timestamp(
            obj.get("resets_at"),
            &format!("model_scoped[{idx}].resets_at"),
        )?;
        rows.push(json!({
            "display_name": display_name,
            "utilization_percent": utilization,
            "resets_at": resets_at,
        }));
    }
    Ok(Value::Array(rows))
}

fn project_extra_usage(value: Option<&Value>) -> Result<Value> {
    let Some(val) = value else {
        return Ok(Value::Null);
    };
    if val.is_null() {
        return Ok(Value::Null);
    }
    let obj = val.as_object().ok_or("invalid extra_usage object")?;
    let is_enabled = obj
        .get("is_enabled")
        .and_then(Value::as_bool)
        .ok_or("extra_usage missing boolean is_enabled")?;
    let monthly_limit_cents =
        validate_optional_cents(obj.get("monthly_limit"), "extra_usage.monthly_limit")?;
    let used_credits_cents =
        validate_optional_cents(obj.get("used_credits"), "extra_usage.used_credits")?;
    let utilization_percent =
        validate_optional_percent(obj.get("utilization"), "extra_usage.utilization", 10_000.0)?;
    let currency = match obj.get("currency") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if s.len() != 3 || !s.bytes().all(|b| b.is_ascii_alphabetic()) {
                return Err("invalid extra_usage.currency".into());
            }
            Some(s.to_ascii_uppercase())
        }
        Some(_) => return Err("invalid extra_usage.currency type".into()),
    };
    Ok(json!({
        "is_enabled": is_enabled,
        "monthly_limit_cents": monthly_limit_cents,
        "used_credits_cents": used_credits_cents,
        "utilization_percent": utilization_percent,
        "currency": currency,
    }))
}

fn validate_and_project(raw: Value) -> Result<Value> {
    let obj = raw
        .as_object()
        .ok_or("get_usage response is not an object")?;
    if !obj.get("session").is_some_and(Value::is_object) {
        return Err("get_usage response missing session object".into());
    }
    let subscription_type =
        validate_optional_safe_label(obj.get("subscription_type"), "subscription_type", 64)?;
    if let Some(ref sub) = subscription_type
        && sub.chars().any(char::is_whitespace)
    {
        return Err("invalid subscription_type".into());
    }
    let rate_limits_available = obj
        .get("rate_limits_available")
        .and_then(Value::as_bool)
        .ok_or("get_usage response missing boolean rate_limits_available")?;

    let raw_limits = obj
        .get("rate_limits")
        .ok_or("get_usage response missing rate_limits field")?;

    let rate_limits = if raw_limits.is_null() {
        Value::Null
    } else {
        if !rate_limits_available {
            return Err(
                "inconsistent get_usage payload: rate_limits present when unavailable".into(),
            );
        }
        let limits_obj = raw_limits
            .as_object()
            .ok_or("get_usage rate_limits is not an object or null")?;
        json!({
            "five_hour": project_window(limits_obj.get("five_hour"), "five_hour")?,
            "seven_day": project_window(limits_obj.get("seven_day"), "seven_day")?,
            "seven_day_oauth_apps": project_window(limits_obj.get("seven_day_oauth_apps"), "seven_day_oauth_apps")?,
            "seven_day_opus": project_window(limits_obj.get("seven_day_opus"), "seven_day_opus")?,
            "seven_day_sonnet": project_window(limits_obj.get("seven_day_sonnet"), "seven_day_sonnet")?,
            "model_scoped": project_model_scoped(limits_obj.get("model_scoped"))?,
            "extra_usage": project_extra_usage(limits_obj.get("extra_usage"))?,
        })
    };

    let projected = json!({
        "subscription_type": subscription_type,
        "rate_limits_available": rate_limits_available,
        "rate_limits": rate_limits,
    });
    if !SHAPE.accepts(&projected) {
        return Err("projected quota payload failed contract shape".into());
    }
    Ok(projected)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_session() -> Value {
        json!({
            "total_cost_usd": 0,
            "total_api_duration_ms": 0,
            "total_duration_ms": 131,
            "total_lines_added": 0,
            "total_lines_removed": 0,
            "model_usage": {}
        })
    }

    #[test]
    fn contract_allows_optional_project_and_rejects_invalid_args() {
        let parser = OPERATION.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from(["cli account usage"])
                .is_ok()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from(["cli account usage", "--project", "/tmp"])
                .is_ok()
        );
        assert!(
            parser
                .try_get_matches_from(["cli account usage", "extra"])
                .is_err()
        );

        assert!(parse_args(&[]).unwrap().is_none());
        assert!(parse_args(&["--unknown".into()]).is_err());
        assert!(parse_args(&["extra".into()]).is_err());
        assert!(parse_args(&["--project".into()]).is_err());
        assert!(
            parse_args(&[
                "--project".into(),
                "/tmp".into(),
                "--project".into(),
                "/tmp".into()
            ])
            .is_err()
        );
        assert!(
            parse_args(&["--project".into(), "/nonexistent/harnctl/quota/dir".into()]).is_err()
        );
    }

    #[test]
    fn projects_no_plan_and_plan_positive_payloads() {
        let no_plan = json!({
            "session": sample_session(),
            "subscription_type": null,
            "rate_limits_available": false,
            "rate_limits": null,
            "behaviors": null
        });
        let out = validate_and_project(no_plan).unwrap();
        assert_eq!(
            out,
            json!({
                "subscription_type": null,
                "rate_limits_available": false,
                "rate_limits": null,
            })
        );

        let plan_positive = json!({
            "session": sample_session(),
            "subscription_type": "max",
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": { "utilization": 42.4, "resets_at": "2026-12-20T03:00:00.000Z" },
                "seven_day": { "utilization": 19, "resets_at": "2026-12-25T00:00:00.000Z" },
                "seven_day_sonnet": { "utilization": 8, "resets_at": "2026-12-25T00:00:00.000Z" },
                "model_scoped": [
                    { "display_name": "Fable", "utilization": 12, "resets_at": "2026-12-25T00:00:00.000Z" }
                ],
                "extra_usage": {
                    "is_enabled": true,
                    "monthly_limit": 50000,
                    "used_credits": 12340,
                    "utilization": 25,
                    "currency": "usd"
                }
            },
            "behaviors": null
        });
        let out = validate_and_project(plan_positive).unwrap();
        assert_eq!(out["subscription_type"], "max");
        assert_eq!(out["rate_limits_available"], true);
        assert_eq!(out["rate_limits"]["five_hour"]["utilization_percent"], 42);
        assert_eq!(out["rate_limits"]["seven_day"]["utilization_percent"], 19);
        assert_eq!(out["rate_limits"]["seven_day_opus"], Value::Null);
        assert_eq!(
            out["rate_limits"]["model_scoped"][0]["display_name"],
            "Fable"
        );
        assert_eq!(out["rate_limits"]["extra_usage"]["currency"], "USD");
        assert_eq!(
            out["rate_limits"]["extra_usage"]["monthly_limit_cents"],
            50000
        );
    }

    #[test]
    fn fails_closed_on_inconsistent_or_malformed_responses() {
        // rate_limits present when rate_limits_available is false
        let inconsistent = json!({
            "session": sample_session(),
            "subscription_type": null,
            "rate_limits_available": false,
            "rate_limits": { "five_hour": { "utilization": 10, "resets_at": "2026-12-20T03:00:00.000Z" } }
        });
        assert!(validate_and_project(inconsistent).is_err());

        // Negative utilization
        let negative_util = json!({
            "session": sample_session(),
            "subscription_type": "pro",
            "rate_limits_available": true,
            "rate_limits": { "five_hour": { "utilization": -1, "resets_at": "2026-12-20T03:00:00.000Z" } }
        });
        assert!(validate_and_project(negative_util).is_err());

        // Invalid timestamp
        let bad_ts = json!({
            "session": sample_session(),
            "subscription_type": "pro",
            "rate_limits_available": true,
            "rate_limits": { "five_hour": { "utilization": 10, "resets_at": "not a timestamp" } }
        });
        assert!(validate_and_project(bad_ts).is_err());

        // Error control response
        let err_lines = vec![
            json!({"type":"control_response","response":{"subtype":"success","request_id":INIT_REQUEST_ID,"response":{}}}).to_string(),
            json!({"type":"control_response","response":{"subtype":"error","request_id":USAGE_REQUEST_ID,"error":"get_usage is not supported"}}).to_string(),
        ];
        assert!(extract_usage_response(&err_lines).is_err());

        // Missing usage response
        let missing_lines = vec![json!({"type":"system","subtype":"init"}).to_string()];
        assert!(extract_usage_response(&missing_lines).is_err());
    }
}
