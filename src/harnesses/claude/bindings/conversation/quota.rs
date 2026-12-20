use crate::core::contract::*;
use crate::core::{Binding, Implementation, Output, Result, Target};
use clap::Arg;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

const INIT_REQUEST_ID: &str = "init-0";
const USAGE_REQUEST_ID: &str = "usage-1";
const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_STDOUT_BYTES: usize = 1024 * 1024;

pub const SHAPE: Shape = Shape::Object(&[
    ("session", Shape::Object(&[])),
    ("subscription_type", Shape::Nullable(&Shape::String)),
    ("rate_limits_available", Shape::Boolean),
    ("rate_limits", Shape::Nullable(&Shape::Object(&[]))),
    ("behaviors", Shape::Nullable(&Shape::Object(&[]))),
    ("behaviors_skipped", Shape::Boolean),
    ("extra", Shape::Object(&[])),
]);

const IMPLEMENTATION: &Implementation = &Implementation {
    id: "stream-json",
    mechanism: crate::core::Mechanism::Stdio,
    custom: false,
    target: Target::Global(handle),
};

fn quota_args() -> Vec<Arg> {
    vec![
        option("project", "DIR").help("Working directory for the read-only control process"),
        flag("include-behaviors")
            .help("Include 7-day local transcript behaviors analysis instead of skipping it"),
    ]
}

pub const BINDING: Binding = Binding::new(
    "usage",
    "[--project DIR] [--include-behaviors]  Read account plan quota, session totals, and rate-limit utilization via non-UI get_usage control request without running a model turn",
    "claude -p --input-format stream-json --output-format stream-json (get_usage)",
    IMPLEMENTATION,
)
.bind(Contract::read("stream-json account usage", quota_args, SHAPE));

#[derive(Debug, PartialEq, Eq)]
struct ParsedArgs {
    project: Option<PathBuf>,
    include_behaviors: bool,
}

fn parse_args(args: &[String]) -> Result<ParsedArgs> {
    let mut project: Option<String> = None;
    let mut include_behaviors = false;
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
        } else if arg == "--include-behaviors" {
            if include_behaviors {
                return Err("duplicate --include-behaviors option".into());
            }
            include_behaviors = true;
        } else if arg.starts_with('-') {
            return Err(format!("unexpected option {arg:?}").into());
        } else {
            return Err(format!("unexpected argument {arg:?}").into());
        }
        i += 1;
    }

    let project = match project {
        None => None,
        Some(raw) => Some(validate_project_dir(&raw)?),
    };
    Ok(ParsedArgs {
        project,
        include_behaviors,
    })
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

const NATIVE_ARGS: &[&str] = &[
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
];

pub fn handle(args: &[String]) -> Result<Output> {
    let parsed = parse_args(args)?;
    let skip_behaviors = !parsed.include_behaviors;
    let raw_lines = run_get_usage(parsed.project.as_deref(), skip_behaviors, TIMEOUT)?;
    let response = extract_usage_response(&raw_lines)?;
    let validated = validate_and_preserve(response, skip_behaviors)?;
    Ok(Output::Json(validated))
}

fn control_payload(skip_behaviors: bool) -> String {
    let init = json!({
        "type": "control_request",
        "request_id": INIT_REQUEST_ID,
        "request": { "subtype": "initialize" }
    });
    let usage = json!({
        "type": "control_request",
        "request_id": USAGE_REQUEST_ID,
        "request": { "subtype": "get_usage", "skip_behaviors": skip_behaviors }
    });
    format!("{init}\n{usage}\n")
}

fn run_get_usage(
    project: Option<&Path>,
    skip_behaviors: bool,
    timeout: Duration,
) -> Result<Vec<String>> {
    let native_args: Vec<String> = NATIVE_ARGS.iter().map(|s| (*s).to_owned()).collect();
    let payload = control_payload(skip_behaviors);
    let mut stdout_buf = Vec::new();
    let opts = crate::core::supervisor::SupervisorOptions {
        current_dir: project,
        envs: &[("DISABLE_AUTOUPDATER", "1")],
        stdin: Some(payload.as_bytes()),
        timeout: Some(timeout),
    };
    let (status, _stderr) = crate::core::supervisor::drive_supervised_with(
        &super::super::super::PRINT_SUPERVISOR,
        &native_args,
        opts,
        |chunk| {
            if stdout_buf.len().saturating_add(chunk.len()) > MAX_STDOUT_BYTES {
                return Err("claude get_usage output exceeded limits or was invalid".into());
            }
            stdout_buf.extend_from_slice(chunk);
            Ok(())
        },
    )
    .map_err(|err| {
        if err.to_string() == "timed out" {
            Box::<dyn std::error::Error>::from("claude get_usage timed out")
        } else {
            err
        }
    })?;
    if !status.success() {
        return Err("claude get_usage exited with non-zero status".into());
    }
    let text = std::str::from_utf8(&stdout_buf)
        .map_err(|_| "claude get_usage output exceeded limits or was invalid")?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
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

fn validate_optional_timestamp(value: Option<&Value>, field: &str) -> Result<()> {
    match value {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(s)) => {
            if s.is_empty()
                || s.len() > 64
                || s.trim() != s
                || s.chars().any(|c| c.is_control() || c.is_whitespace())
                || !s.contains('T')
            {
                return Err(format!("invalid {field} timestamp").into());
            }
            Ok(())
        }
        Some(_) => Err(format!("invalid {field} timestamp type").into()),
    }
}

fn validate_optional_number(value: Option<&Value>, field: &str, max: Option<f64>) -> Result<()> {
    match value {
        None | Some(Value::Null) => Ok(()),
        Some(v) => {
            let Some(n) = v.as_f64() else {
                return Err(format!("invalid {field} type").into());
            };
            if !n.is_finite() || n < 0.0 || max.is_some_and(|m| n > m) {
                return Err(format!("invalid {field} range").into());
            }
            Ok(())
        }
    }
}

fn validate_window(value: &Value, name: &str) -> Result<()> {
    if value.is_null() {
        return Ok(());
    }
    let obj = value
        .as_object()
        .ok_or_else(|| format!("invalid {name} window object"))?;
    validate_optional_number(
        obj.get("utilization"),
        &format!("{name}.utilization"),
        Some(100.0),
    )?;
    validate_optional_timestamp(obj.get("resets_at"), &format!("{name}.resets_at"))?;
    Ok(())
}

fn validate_model_scoped(value: &Value) -> Result<()> {
    if value.is_null() {
        return Ok(());
    }
    let arr = value.as_array().ok_or("invalid model_scoped array")?;
    for (idx, item) in arr.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| format!("invalid model_scoped[{idx}] object"))?;
        validate_optional_safe_label(
            obj.get("display_name"),
            &format!("model_scoped[{idx}].display_name"),
            128,
        )?
        .ok_or_else(|| format!("missing model_scoped[{idx}].display_name"))?;
        validate_optional_number(
            obj.get("utilization"),
            &format!("model_scoped[{idx}].utilization"),
            Some(100.0),
        )?;
        validate_optional_timestamp(
            obj.get("resets_at"),
            &format!("model_scoped[{idx}].resets_at"),
        )?;
    }
    Ok(())
}

fn validate_extra_usage(value: &Value) -> Result<()> {
    if value.is_null() {
        return Ok(());
    }
    let obj = value.as_object().ok_or("invalid extra_usage object")?;
    obj.get("is_enabled")
        .and_then(Value::as_bool)
        .ok_or("extra_usage missing boolean is_enabled")?;
    validate_optional_number(obj.get("monthly_limit"), "extra_usage.monthly_limit", None)?;
    validate_optional_number(obj.get("used_credits"), "extra_usage.used_credits", None)?;
    validate_optional_number(
        obj.get("utilization"),
        "extra_usage.utilization",
        Some(10_000.0),
    )?;
    match obj.get("currency") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) => {
            if s.len() != 3 || !s.bytes().all(|b| b.is_ascii_alphabetic()) {
                return Err("invalid extra_usage.currency".into());
            }
        }
        Some(_) => return Err("invalid extra_usage.currency type".into()),
    }
    Ok(())
}

fn validate_session(value: &Value) -> Result<()> {
    let obj = value
        .as_object()
        .ok_or("get_usage response missing session object")?;
    for field in [
        "total_cost_usd",
        "total_api_duration_ms",
        "total_duration_ms",
        "total_lines_added",
        "total_lines_removed",
    ] {
        validate_optional_number(obj.get(field), &format!("session.{field}"), None)?;
    }
    if let Some(mu) = obj.get("model_usage")
        && !mu.is_object()
    {
        return Err("invalid session.model_usage type".into());
    }
    Ok(())
}

fn validate_rate_limits(raw_limits: &Value, rate_limits_available: bool) -> Result<()> {
    if raw_limits.is_null() {
        return Ok(());
    }
    if !rate_limits_available {
        return Err("inconsistent get_usage payload: rate_limits present when unavailable".into());
    }
    let limits_obj = raw_limits
        .as_object()
        .ok_or("get_usage rate_limits is not an object or null")?;
    for window in [
        "five_hour",
        "seven_day",
        "seven_day_oauth_apps",
        "seven_day_opus",
        "seven_day_sonnet",
    ] {
        if let Some(val) = limits_obj.get(window) {
            validate_window(val, window)?;
        }
    }
    if let Some(ms) = limits_obj.get("model_scoped") {
        validate_model_scoped(ms)?;
    }
    if let Some(eu) = limits_obj.get("extra_usage") {
        validate_extra_usage(eu)?;
    }
    Ok(())
}

fn validate_and_preserve(raw: Value, skip_behaviors: bool) -> Result<Value> {
    let obj = raw
        .as_object()
        .ok_or("get_usage response is not an object")?;
    let session = obj
        .get("session")
        .ok_or("get_usage response missing session object")?;
    validate_session(session)?;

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
    validate_rate_limits(raw_limits, rate_limits_available)?;

    let behaviors = match obj.get("behaviors") {
        None | Some(Value::Null) => Value::Null,
        Some(v) if v.is_object() => {
            if skip_behaviors {
                Value::Null
            } else {
                v.clone()
            }
        }
        Some(_) => return Err("invalid get_usage behaviors type".into()),
    };

    let mut extra = Map::new();
    for (k, v) in obj {
        if !matches!(
            k.as_str(),
            "session" | "subscription_type" | "rate_limits_available" | "rate_limits" | "behaviors"
        ) {
            extra.insert(k.clone(), v.clone());
        }
    }

    let preserved = json!({
        "session": session.clone(),
        "subscription_type": subscription_type,
        "rate_limits_available": rate_limits_available,
        "rate_limits": raw_limits.clone(),
        "behaviors": behaviors,
        "behaviors_skipped": skip_behaviors,
        "extra": Value::Object(extra),
    });
    if !SHAPE.accepts(&preserved) {
        return Err("quota payload failed contract shape".into());
    }
    Ok(preserved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_session() -> Value {
        json!({
            "total_cost_usd": 0.125,
            "total_api_duration_ms": 0,
            "total_duration_ms": 131,
            "total_lines_added": 0,
            "total_lines_removed": 0,
            "model_usage": {
                "claude-haiku-5-5": {
                    "inputTokens": 10,
                    "outputTokens": 5,
                    "costUSD": 0.125
                }
            }
        })
    }

    #[test]
    fn contract_allows_optional_project_and_include_behaviors_and_rejects_invalid_args() {
        let parser = BINDING.contract.unwrap().parser();
        assert!(
            parser
                .clone()
                .try_get_matches_from(["stream-json account usage"])
                .is_ok()
        );
        assert!(
            parser
                .clone()
                .try_get_matches_from([
                    "stream-json account usage",
                    "--project",
                    "/tmp",
                    "--include-behaviors",
                ])
                .is_ok()
        );
        assert!(
            parser
                .try_get_matches_from(["stream-json account usage", "extra"])
                .is_err()
        );

        assert_eq!(
            parse_args(&[]).unwrap(),
            ParsedArgs {
                project: None,
                include_behaviors: false,
            }
        );
        assert_eq!(
            parse_args(&["--include-behaviors".into()]).unwrap(),
            ParsedArgs {
                project: None,
                include_behaviors: true,
            }
        );
        assert!(parse_args(&["--unknown".into()]).is_err());
        assert!(parse_args(&["extra".into()]).is_err());
        assert!(parse_args(&["--project".into()]).is_err());
        assert!(
            parse_args(&["--include-behaviors".into(), "--include-behaviors".into()]).is_err()
        );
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
    fn preserves_no_plan_and_plan_positive_payloads_without_rounding_or_dropping_fields() {
        let no_plan = json!({
            "session": sample_session(),
            "subscription_type": null,
            "rate_limits_available": false,
            "rate_limits": null,
            "behaviors": null
        });
        let out = validate_and_preserve(no_plan, true).unwrap();
        assert_eq!(
            out,
            json!({
                "session": sample_session(),
                "subscription_type": null,
                "rate_limits_available": false,
                "rate_limits": null,
                "behaviors": null,
                "behaviors_skipped": true,
                "extra": {},
            })
        );

        let mut model_rows = Vec::new();
        for idx in 0..70 {
            model_rows.push(json!({
                "display_name": format!("Model-{idx}"),
                "utilization": if idx == 0 { json!(0) } else { json!(idx as f64 + 0.25) },
                "resets_at": "2026-12-25T00:00:00.000Z"
            }));
        }

        let plan_positive = json!({
            "session": sample_session(),
            "subscription_type": "max",
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": { "utilization": 42.5, "resets_at": "2026-12-20T03:00:00.000Z", "window_extra": "kept" },
                "seven_day": { "utilization": 0, "resets_at": null },
                "seven_day_sonnet": { "utilization": 8.75, "resets_at": "2026-12-25T00:00:00.000Z" },
                "model_scoped": model_rows,
                "extra_usage": {
                    "is_enabled": true,
                    "monthly_limit": 50000,
                    "used_credits": 12340.5,
                    "utilization": 24.68,
                    "currency": "usd",
                    "tier": "custom"
                },
                "future_bucket": { "utilization": 3.5 }
            },
            "behaviors": { "day": { "request_count": 1, "session_count": 1 } },
            "future_top": "value"
        });
        let out = validate_and_preserve(plan_positive, false).unwrap();
        assert_eq!(out["subscription_type"], "max");
        assert_eq!(out["rate_limits_available"], true);
        assert_eq!(out["behaviors_skipped"], false);
        assert_eq!(out["behaviors"]["day"]["request_count"], 1);
        assert_eq!(out["session"]["total_cost_usd"], 0.125);
        assert_eq!(out["rate_limits"]["five_hour"]["utilization"], 42.5);
        assert_eq!(out["rate_limits"]["five_hour"]["window_extra"], "kept");
        assert_eq!(out["rate_limits"]["seven_day"]["utilization"], 0);
        assert!(out["rate_limits"].get("seven_day_opus").is_none());
        assert_eq!(out["rate_limits"]["model_scoped"].as_array().unwrap().len(), 70);
        assert_eq!(out["rate_limits"]["model_scoped"][0]["utilization"], 0);
        assert_eq!(out["rate_limits"]["model_scoped"][1]["utilization"], 1.25);
        assert_eq!(out["rate_limits"]["extra_usage"]["currency"], "usd");
        assert_eq!(out["rate_limits"]["extra_usage"]["used_credits"], 12340.5);
        assert_eq!(out["rate_limits"]["extra_usage"]["utilization"], 24.68);
        assert_eq!(out["rate_limits"]["extra_usage"]["tier"], "custom");
        assert_eq!(out["rate_limits"]["future_bucket"]["utilization"], 3.5);
        assert_eq!(out["extra"]["future_top"], "value");
    }

    #[test]
    fn distinguishes_absent_vs_empty_model_scoped_and_preserves_control_payload() {
        assert!(control_payload(true).contains("\"skip_behaviors\":true"));
        assert!(control_payload(false).contains("\"skip_behaviors\":false"));

        let absent_ms = json!({
            "session": sample_session(),
            "subscription_type": "max",
            "rate_limits_available": true,
            "rate_limits": { "five_hour": { "utilization": 0, "resets_at": null } },
            "behaviors": null
        });
        let out_absent = validate_and_preserve(absent_ms, true).unwrap();
        assert!(out_absent["rate_limits"].get("model_scoped").is_none());

        let empty_ms = json!({
            "session": sample_session(),
            "subscription_type": "max",
            "rate_limits_available": true,
            "rate_limits": { "five_hour": { "utilization": 0, "resets_at": null }, "model_scoped": [] },
            "behaviors": null
        });
        let out_empty = validate_and_preserve(empty_ms, true).unwrap();
        assert_eq!(out_empty["rate_limits"]["model_scoped"], json!([]));
    }

    #[test]
    fn fails_closed_on_inconsistent_or_malformed_responses() {
        let inconsistent = json!({
            "session": sample_session(),
            "subscription_type": null,
            "rate_limits_available": false,
            "rate_limits": { "five_hour": { "utilization": 10, "resets_at": "2026-12-20T03:00:00.000Z" } }
        });
        assert!(validate_and_preserve(inconsistent, true).is_err());

        let negative_util = json!({
            "session": sample_session(),
            "subscription_type": "pro",
            "rate_limits_available": true,
            "rate_limits": { "five_hour": { "utilization": -1, "resets_at": "2026-12-20T03:00:00.000Z" } }
        });
        assert!(validate_and_preserve(negative_util, true).is_err());

        let bad_ts = json!({
            "session": sample_session(),
            "subscription_type": "pro",
            "rate_limits_available": true,
            "rate_limits": { "five_hour": { "utilization": 10, "resets_at": "not a timestamp" } }
        });
        assert!(validate_and_preserve(bad_ts, true).is_err());

        let err_lines = vec![
            json!({"type":"control_response","response":{"subtype":"success","request_id":INIT_REQUEST_ID,"response":{}}}).to_string(),
            json!({"type":"control_response","response":{"subtype":"error","request_id":USAGE_REQUEST_ID,"error":"get_usage is not supported"}}).to_string(),
        ];
        assert!(extract_usage_response(&err_lines).is_err());

        let missing_lines = vec![json!({"type":"system","subtype":"init"}).to_string()];
        assert!(extract_usage_response(&missing_lines).is_err());
    }
}
