use crate::core::contract::*;
use crate::core::{Implementation, Operation, Output, Result, Target};
use crate::harnesses::codex::interfaces::app_server::{
    AppServerClient, Config, codex_stdio_command,
};
use clap::{Arg, ArgMatches};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

const SKILL_SCOPES: [&str; 4] = ["user", "repo", "system", "admin"];

const SKILL: Shape = Shape::Object(&[
    ("name", Shape::String),
    ("description", Shape::String),
    ("path", Shape::String),
    ("scope", Shape::String),
    ("enabled", Shape::Boolean),
    ("pluginId", Shape::Nullable(&Shape::String)),
]);

const SKILL_ERROR: Shape = Shape::Object(&[("path", Shape::String), ("message", Shape::String)]);

const SKILLS_ENTRY: Shape = Shape::Object(&[
    ("cwd", Shape::String),
    ("skills", Shape::Array(&SKILL)),
    ("errors", Shape::Array(&SKILL_ERROR)),
]);

const SKILLS_LIST_RESPONSE: Shape = Shape::Object(&[("data", Shape::Array(&SKILLS_ENTRY))]);

const APP_SERVER_LIST: &Implementation = &Implementation {
    id: "app-server",
    interface: "App Server (stdio)",
    custom: false,
    target: Target::Library(list),
    tested: None,
}
.tested_on(
    "0.179.0",
    "tests/codex_skills.py",
    "disposable stdio App Server against isolated local Codex skills",
);

fn list_args() -> Vec<Arg> {
    vec![
        option("project", "DIR").required(true),
        flag("force-reload"),
    ]
}

pub const INVENTORY: &[Operation] = &[Operation::new(
    "protocol.skills.list",
    "List discovered skills for an explicit project directory",
    "client->server skills/list · app-server-protocol/src/protocol/common.rs#ClientRequest::SkillsList",
    APP_SERVER_LIST,
)
.bind(Contract::read("app-server skills list", list_args, SKILLS_LIST_RESPONSE))];

pub fn list(args: &ArgMatches) -> Result<Output> {
    let project = parse_project(args)?;
    let params = build_list_params(&project, args)?;
    let mut cmd = codex_stdio_command(super::super::NAME);
    cmd.current_dir(&project);
    let response = list_with_command(cmd, Config::default(), &project, params)?;
    Ok(Output::Json(response))
}

fn list_with_command(
    command: Command,
    config: Config,
    project: &Path,
    params: Value,
) -> Result<Value> {
    with_app_server(command, config, |client| {
        let raw = client.request_raw("skills/list", Some(params))?;
        validate_list_response(project, raw)
    })
}

fn with_app_server<F>(command: Command, config: Config, op: F) -> Result<Value>
where
    F: FnOnce(&mut AppServerClient) -> Result<Value>,
{
    let mut client = AppServerClient::connect(command, config)?;
    let value = op(&mut client)?;
    client.shutdown()?;
    Ok(value)
}

fn parse_project(args: &ArgMatches) -> Result<PathBuf> {
    let raw = args
        .get_one::<String>("project")
        .ok_or("missing --project directory")?;
    if raw.is_empty() {
        return Err("expected non-empty --project directory".into());
    }
    let canonical = Path::new(raw)
        .canonicalize()
        .map_err(|_| "project directory does not exist or cannot be resolved")?;
    if !canonical.is_dir() {
        return Err("expected --project to be a directory".into());
    }
    if canonical.to_str().is_none() {
        return Err("expected UTF-8 --project path".into());
    }
    Ok(canonical)
}

fn build_list_params(project: &Path, args: &ArgMatches) -> Result<Value> {
    let project_str = project.to_str().ok_or("expected UTF-8 --project path")?;
    let mut map = Map::new();
    map.insert(
        "cwds".into(),
        Value::Array(vec![Value::String(project_str.to_owned())]),
    );
    if args.get_flag("force-reload") {
        map.insert("forceReload".into(), Value::Bool(true));
    }
    Ok(Value::Object(map))
}

fn same_project(expected_canonical: &Path, recorded_cwd: &str) -> bool {
    if recorded_cwd.is_empty() {
        return false;
    }
    let recorded = Path::new(recorded_cwd);
    if !recorded.is_absolute() {
        return false;
    }
    let resolved = recorded
        .canonicalize()
        .unwrap_or_else(|_| recorded.to_path_buf());
    resolved == expected_canonical
}

fn validate_list_response(expected_project: &Path, response: Value) -> Result<Value> {
    let data = response
        .get("data")
        .and_then(Value::as_array)
        .ok_or("app-server skills/list response missing `data` array")?;
    if data.len() != 1 {
        return Err(format!(
            "app-server skills/list response expected 1 project entry, got {}",
            data.len()
        )
        .into());
    }
    let entry = data[0]
        .as_object()
        .ok_or("app-server skills/list entry must be an object")?;
    let cwd = entry
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or("app-server skills/list entry missing `cwd`")?;
    if !same_project(expected_project, cwd) {
        return Err(
            "app-server returned skills for a directory outside the requested project".into(),
        );
    }
    let skills = entry
        .get("skills")
        .and_then(Value::as_array)
        .ok_or("app-server skills/list entry missing `skills` array")?;
    for skill in skills {
        let scope = skill
            .get("scope")
            .and_then(Value::as_str)
            .ok_or("app-server skill entry missing `scope`")?;
        if !SKILL_SCOPES.contains(&scope) {
            return Err(format!("app-server returned unrecognized skill scope `{scope}`").into());
        }
    }
    if !SKILLS_LIST_RESPONSE.accepts(&response) {
        return Err("app-server skills/list returned an unexpected response shape".into());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "harnctl-codex-skills-{label}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn list_parser() -> clap::Command {
        INVENTORY[0].contract.unwrap().parser()
    }

    fn mock_server(script: &str) -> Command {
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args(["-u", "-c", script]);
        cmd
    }

    fn fast_config() -> Config {
        Config {
            timeout: Duration::from_secs(3),
            shutdown_timeout: Duration::from_secs(1),
            ..Config::default()
        }
    }

    fn sample_skill(name: &str, path: &Path, scope: &str) -> Value {
        json!({
            "name": name,
            "description": format!("Description for {name}"),
            "path": path.to_str().unwrap(),
            "scope": scope,
            "enabled": true,
            "pluginId": null
        })
    }

    #[test]
    fn parse_project_resolves_symlinks_and_rejects_invalid_paths() {
        let tmp = TempDir::new("project");
        let real = tmp.path().join("proj-a");
        let link = tmp.path().join("proj-a-link");
        let file = tmp.path().join("file.txt");
        fs::create_dir(&real).unwrap();
        symlink(&real, &link).unwrap();
        fs::write(&file, "not a dir").unwrap();

        let matches = list_parser()
            .try_get_matches_from([
                "app-server skills list",
                "--project",
                link.to_str().unwrap(),
            ])
            .unwrap();
        assert_eq!(
            parse_project(&matches).unwrap(),
            real.canonicalize().unwrap()
        );

        let file_matches = list_parser()
            .try_get_matches_from([
                "app-server skills list",
                "--project",
                file.to_str().unwrap(),
            ])
            .unwrap();
        assert!(parse_project(&file_matches).is_err());

        let missing = tmp.path().join("does-not-exist");
        let missing_matches = list_parser()
            .try_get_matches_from([
                "app-server skills list",
                "--project",
                missing.to_str().unwrap(),
            ])
            .unwrap();
        assert!(parse_project(&missing_matches).is_err());

        let empty_matches = list_parser()
            .try_get_matches_from(["app-server skills list", "--project", ""])
            .unwrap();
        assert!(parse_project(&empty_matches).is_err());

        assert!(
            list_parser()
                .try_get_matches_from(["app-server skills list"])
                .is_err()
        );
    }

    #[test]
    fn builds_explicit_project_params_with_optional_force_reload() {
        let tmp = TempDir::new("params");
        let matches = list_parser()
            .try_get_matches_from([
                "app-server skills list",
                "--project",
                tmp.path().to_str().unwrap(),
            ])
            .unwrap();
        let params = build_list_params(tmp.path(), &matches).unwrap();
        assert_eq!(
            params,
            json!({
                "cwds": [tmp.path().to_str().unwrap()]
            })
        );

        let reload_matches = list_parser()
            .try_get_matches_from([
                "app-server skills list",
                "--project",
                tmp.path().to_str().unwrap(),
                "--force-reload",
            ])
            .unwrap();
        let reload_params = build_list_params(tmp.path(), &reload_matches).unwrap();
        assert_eq!(
            reload_params,
            json!({
                "cwds": [tmp.path().to_str().unwrap()],
                "forceReload": true
            })
        );
    }

    #[test]
    fn validates_response_shape_and_rejects_unrelated_or_malformed_entries() {
        let tmp = TempDir::new("validate");
        let proj_a = tmp.path().join("proj-a");
        let proj_b = tmp.path().join("proj-b");
        fs::create_dir(&proj_a).unwrap();
        fs::create_dir(&proj_b).unwrap();

        let skill_path = proj_a.join(".agents/skills/alpha/SKILL.md");
        let valid = json!({
            "data": [{
                "cwd": proj_a.to_str().unwrap(),
                "skills": [sample_skill("alpha", &skill_path, "repo")],
                "errors": []
            }]
        });
        assert!(validate_list_response(&proj_a, valid).is_ok());

        let wrong_cwd = json!({
            "data": [{
                "cwd": proj_b.to_str().unwrap(),
                "skills": [],
                "errors": []
            }]
        });
        let err = validate_list_response(&proj_a, wrong_cwd).unwrap_err();
        assert!(err.to_string().contains("outside the requested project"));

        let empty_data = json!({ "data": [] });
        assert!(validate_list_response(&proj_a, empty_data).is_err());

        let extra_entries = json!({
            "data": [
                { "cwd": proj_a.to_str().unwrap(), "skills": [], "errors": [] },
                { "cwd": proj_b.to_str().unwrap(), "skills": [], "errors": [] }
            ]
        });
        assert!(validate_list_response(&proj_a, extra_entries).is_err());

        let bad_scope = json!({
            "data": [{
                "cwd": proj_a.to_str().unwrap(),
                "skills": [sample_skill("alpha", &skill_path, "workspace")],
                "errors": []
            }]
        });
        let err = validate_list_response(&proj_a, bad_scope).unwrap_err();
        assert!(err.to_string().contains("unrecognized skill scope"));
    }

    #[test]
    fn lists_skills_over_mock_app_server_and_enforces_project_scope() {
        let tmp = TempDir::new("mock");
        let proj_a = tmp.path().join("proj-a");
        let proj_b = tmp.path().join("proj-b");
        fs::create_dir(&proj_a).unwrap();
        fs::create_dir(&proj_b).unwrap();

        let script = r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"id": msg["id"], "result": {"userAgent": "codex/0.179.0", "codexHome": "/tmp/codex-home", "platformFamily": "unix", "platformOs": "macos"}}), flush=True)
    elif method == "initialized":
        continue
    elif method == "skills/list":
        params = msg.get("params") or {}
        cwds = params.get("cwds") or []
        cwd = cwds[0]
        force_reload = bool(params.get("forceReload", False))
        print(json.dumps({
            "id": msg["id"],
            "result": {
                "data": [{
                    "cwd": cwd,
                    "skills": [{
                        "name": "alpha-skill",
                        "description": "reloaded" if force_reload else "cached",
                        "path": cwd + "/.agents/skills/alpha-skill/SKILL.md",
                        "scope": "repo",
                        "enabled": True,
                        "pluginId": None
                    }],
                    "errors": []
                }]
            }
        }), flush=True)
"#;

        let params = json!({
            "cwds": [proj_a.to_str().unwrap()],
            "forceReload": true
        });
        let result =
            list_with_command(mock_server(script), fast_config(), &proj_a, params).unwrap();
        assert_eq!(result["data"][0]["cwd"], proj_a.to_str().unwrap());
        assert_eq!(result["data"][0]["skills"][0]["name"], "alpha-skill");
        assert_eq!(result["data"][0]["skills"][0]["description"], "reloaded");
        assert_eq!(result["data"][0]["skills"][0]["scope"], "repo");

        // Server returning a different project's cwd must be rejected.
        let wrong_cwd_script = format!(
            r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({{"id": msg["id"], "result": {{"userAgent": "codex/0.179.0", "codexHome": "/tmp/codex-home", "platformFamily": "unix", "platformOs": "macos"}}}}), flush=True)
    elif method == "initialized":
        continue
    elif method == "skills/list":
        print(json.dumps({{
            "id": msg["id"],
            "result": {{
                "data": [{{
                    "cwd": {wrong_cwd:?},
                    "skills": [],
                    "errors": []
                }}]
            }}
        }}), flush=True)
"#,
            wrong_cwd = proj_b.to_str().unwrap()
        );
        let err = list_with_command(
            mock_server(&wrong_cwd_script),
            fast_config(),
            &proj_a,
            json!({ "cwds": [proj_a.to_str().unwrap()] }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("outside the requested project"));
    }

    #[test]
    fn propagates_app_server_rpc_errors() {
        let tmp = TempDir::new("rpc-err");
        let script = r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"id": msg["id"], "result": {"userAgent": "codex/0.179.0", "codexHome": "/tmp/codex-home", "platformFamily": "unix", "platformOs": "macos"}}), flush=True)
    elif method == "initialized":
        continue
    elif method == "skills/list":
        print(json.dumps({"id": msg["id"], "error": {"code": -32603, "message": "skills scan failed"}}), flush=True)
"#;
        let err = list_with_command(
            mock_server(script),
            fast_config(),
            tmp.path(),
            json!({ "cwds": [tmp.path().to_str().unwrap()] }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("skills scan failed"));
    }
}
