use super::super::subagents::{directory, parse_step, reader, records};
use super::super::acp_session::WorkspaceFilter;
use super::arg;
use crate::core::Result;
use clap::ArgMatches;
use serde_json::Value;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};

const DESCRIPTOR_LIMIT: u64 = 4 * 1024 * 1024;
const MAX_BRAIN_ENTRIES: usize = 4096;
const MAX_ANCESTOR_DEPTH: usize = 32;

pub(in super::super) struct ChildTarget<'a> {
    pub parent: &'a str,
    pub home: PathBuf,
    pub brain: PathBuf,
}

pub(in super::super) struct VerifiedChildAncestry {
    pub root: String,
    pub ancestors: Vec<String>,
}

fn validate_safe_dir(raw: &str, label: &str) -> Result<PathBuf> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(format!("invalid {label} directory").into());
    }
    let path = Path::new(raw);
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(format!("{label} must be an absolute path without '..'").into());
    }
    let trimmed = raw.trim_end_matches('/');
    let check_path = if trimmed.is_empty() { "/" } else { trimmed };
    let meta = fs::symlink_metadata(check_path)?;
    if !meta.is_dir() {
        return Err(format!("{label} must be a non-symlink directory").into());
    }
    let canonical = Path::new(check_path).canonicalize()?;
    if !canonical.is_dir() {
        return Err(format!("{label} is not a directory").into());
    }
    Ok(canonical)
}

pub(in super::super) fn validate_safe_dir_arg(raw: &str, label: &str) -> Result<PathBuf> {
    validate_safe_dir(raw, &format!("--{label}"))
}

// `agy acp` (invoked without `--gemini-dir` or `--app-data-dir`) resolves its data root
// strictly from `$HOME/.gemini/antigravity-cli/brain`, ignoring XDG_* overrides.
fn resolve_authoritative_profile_from(raw_home: Option<&OsStr>) -> Result<(PathBuf, PathBuf)> {
    let raw_home = raw_home.ok_or("HOME must be set to resolve authoritative AGY profile")?;
    let home_str = raw_home
        .to_str()
        .ok_or("HOME must be valid UTF-8 to resolve authoritative AGY profile")?;
    let home = validate_safe_dir(home_str, "HOME")?;
    let brain = directory(&home, &[".gemini", "antigravity-cli", "brain"])?;
    let canonical_brain = brain.canonicalize()?;
    if !canonical_brain.is_dir() {
        return Err("AGY brain is not a directory".into());
    }
    Ok((home, canonical_brain))
}

pub(in super::super) fn resolve_authoritative_profile() -> Result<(PathBuf, PathBuf)> {
    let raw_home = std::env::var_os("HOME");
    resolve_authoritative_profile_from(raw_home.as_deref())
}

pub(in super::super) fn resolve_brain_profile(raw_brain: Option<&str>) -> Result<PathBuf> {
    match raw_brain {
        Some(raw) => validate_safe_dir_arg(raw, "brain"),
        None => resolve_authoritative_profile().map(|(_, brain)| brain),
    }
}

pub(in super::super) fn verify_project_and_neutral(
    project: &str,
) -> Result<(String, WorkspaceFilter, WorkspaceFilter)> {
    use std::os::unix::fs::MetadataExt;
    let path = validate_safe_dir_arg(project, "project")?;
    let project_meta = path.metadata()?;
    if !project_meta.is_dir() {
        return Err("project is not a directory".into());
    }
    let neutral = Path::new("/var/empty").canonicalize()?;
    let metadata = neutral.metadata()?;
    if metadata.uid() != 0 || metadata.mode() & 0o022 != 0 || neutral.read_dir()?.next().is_some() {
        return Err("expected a protected, empty /var/empty for AGY scoping".into());
    }
    if project_meta.dev() == metadata.dev() && project_meta.ino() == metadata.ino() {
        return Err("the AGY fallback directory cannot be a project".into());
    }
    let project_str = path.to_str().ok_or("non-UTF8 project")?.to_owned();
    let ws = WorkspaceFilter::exact(&project_str)?;
    let neutral_ws = WorkspaceFilter::exact(neutral.to_str().ok_or("non-UTF8 neutral")?)?;
    Ok((project_str, ws, neutral_ws))
}

pub(super) fn parse_child_target<'a>(
    m: &'a ArgMatches,
    session_id: Option<&str>,
) -> Result<Option<ChildTarget<'a>>> {
    if !m.contains_id("parent") {
        return Ok(None);
    }
    let session = session_id.ok_or("--parent requires --session or --load-session")?;
    let parent = arg(m, "parent")?;
    if !super::super::valid_id(session) {
        return Err("invalid session conversation ID".into());
    }
    if !super::super::valid_id(parent) {
        return Err("invalid --parent conversation ID".into());
    }
    if session == parent {
        return Err("child session ID cannot equal parent session ID".into());
    }
    let (home, brain) = resolve_authoritative_profile()?;
    Ok(Some(ChildTarget { parent, home, brain }))
}

pub(super) fn file_uri_to_path(uri: &str) -> Result<String> {
    let rest = uri
        .strip_prefix("file://")
        .filter(|path| path.starts_with('/'))
        .ok_or("child workspace URI must be a local file:/// URI")?;
    if rest.contains(['?', '#']) {
        return Err("child workspace URI must not contain query or fragment".into());
    }
    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("incomplete percent-encoding in child workspace URI".into());
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| "invalid UTF-8 escape in child workspace URI")?;
            let val = u8::from_str_radix(hex, 16)
                .map_err(|_| "invalid hex escape in child workspace URI")?;
            i += 3;
            val
        } else {
            let val = bytes[i];
            i += 1;
            val
        };
        if byte == 0 {
            return Err("NUL byte in child workspace URI".into());
        }
        decoded.push(byte);
    }
    let path =
        String::from_utf8(decoded).map_err(|_| "non-UTF-8 path in child workspace URI")?;
    let normalized = WorkspaceFilter::exact(&path)?;
    Ok(normalized.path().to_string())
}

pub(super) fn verify_workspace_uris(
    uris: &Value,
    ws: &WorkspaceFilter,
    neutral: &WorkspaceFilter,
) -> Result<()> {
    let entries = uris
        .as_array()
        .ok_or("child descriptor missing workspaceUris array")?;
    if entries.is_empty() {
        return Err("child descriptor has empty workspaceUris".into());
    }
    let mut matched_project = false;
    for entry in entries {
        let raw = entry
            .as_str()
            .ok_or("child workspaceUris entry must be a string")?;
        let path = file_uri_to_path(raw)?;
        if neutral.matches(&path) {
            continue;
        }
        if ws.matches(&path) {
            matched_project = true;
        } else {
            return Err("child descriptor workspaceUris references an unrelated project".into());
        }
    }
    if !matched_project {
        return Err("child descriptor workspaceUris does not match requested project".into());
    }
    Ok(())
}

fn verify_child_descriptor(
    brain: &Path,
    parent: &str,
    child: &str,
    ws: &WorkspaceFilter,
    neutral: &WorkspaceFilter,
) -> Result<Value> {
    let subagents = directory(brain, &[parent, ".system_generated", "subagents"])?;
    let mut data = Vec::new();
    reader(&subagents.join(format!("{child}.json")))?
        .take(DESCRIPTOR_LIMIT + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > DESCRIPTOR_LIMIT {
        return Err("oversized AGY child descriptor".into());
    }
    let v: Value = serde_json::from_slice(&data)?;
    if v["conversationId"].as_str() != Some(child) {
        return Err("child descriptor ID mismatch".into());
    }
    if !v["state"]
        .as_str()
        .is_some_and(|state| state.starts_with("SUBAGENT_STATE_"))
    {
        return Err("invalid AGY child descriptor state".into());
    }
    verify_workspace_uris(&v["workspaceUris"], ws, neutral)?;
    Ok(v)
}

pub(in super::super) fn find_parents_of(brain: &Path, child: &str) -> Result<Vec<String>> {
    let mut parents = Vec::new();
    let filename = format!("{child}.json");
    for (count, entry) in fs::read_dir(brain)?.enumerate() {
        if count >= MAX_BRAIN_ENTRIES {
            return Err("AGY brain directory exceeded entry limit".into());
        }
        let entry = entry?;
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if !super::super::valid_id(name) {
            continue;
        }
        let candidate = entry
            .path()
            .join(".system_generated")
            .join("subagents")
            .join(&filename);
        match candidate.symlink_metadata() {
            Ok(_) => parents.push(name.to_owned()),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(parents)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChildAccess {
    /// Read-only or independent fork snapshot of persisted steps (running or completed child).
    Snapshot,
    /// Cross-connection resume/prompt write path requiring a completed child transcript.
    Completed,
}

fn verify_child_transcript(brain: &Path, child: &str) -> Result<Value> {
    let logs = directory(brain, &[child, ".system_generated", "logs"])?;
    let mut last_raw: Option<Value> = None;
    records(reader(&logs.join("transcript.jsonl"))?, |v| {
        parse_step(&v)?;
        last_raw = Some(v);
        Ok(())
    })?;
    last_raw.ok_or_else(|| "child transcript has no recorded steps".into())
}

fn verify_completed_child_transcript(brain: &Path, child: &str) -> Result<()> {
    let last = verify_child_transcript(brain, child)?;
    let step_type = last["type"].as_str().unwrap_or("");
    let is_planner = matches!(
        step_type,
        "PLANNER_RESPONSE" | "CORTEX_STEP_TYPE_PLANNER_RESPONSE"
    );
    let is_done = last["status"].as_str() == Some("DONE");
    let has_pending_tools = last
        .get("tool_calls")
        .and_then(Value::as_array)
        .is_some_and(|calls| !calls.is_empty());
    if !is_planner || !is_done || has_pending_tools {
        return Err("child session has not completed a final planner response".into());
    }
    Ok(())
}

/// Verify direct parentage, unambiguous ancestor chain, workspace membership, and path safety
/// without requiring child completion (safe for read-only snapshots of running children).
pub(in super::super) fn verify_child_ancestry(
    ws: &WorkspaceFilter,
    child: &str,
    target: &ChildTarget<'_>,
    neutral: &WorkspaceFilter,
) -> Result<VerifiedChildAncestry> {
    verify_child_descriptor(&target.brain, target.parent, child, ws, neutral)?;
    let direct_parents = find_parents_of(&target.brain, child)?;
    if direct_parents.len() != 1 || direct_parents[0] != target.parent {
        return Err("ambiguous or mismatched parent for child session".into());
    }

    let mut cur = target.parent.to_owned();
    let mut ancestors = vec![cur.clone()];
    let mut visited = HashSet::from([child.to_owned(), cur.clone()]);
    for depth in 0..=MAX_ANCESTOR_DEPTH {
        let parents = find_parents_of(&target.brain, &cur)?;
        match parents.len() {
            0 => break,
            1 => {
                if depth == MAX_ANCESTOR_DEPTH {
                    return Err("subagent ancestor chain exceeded depth limit".into());
                }
                let grandparent = parents.into_iter().next().unwrap();
                if !visited.insert(grandparent.clone()) {
                    return Err("cycle in subagent parent chain".into());
                }
                verify_child_descriptor(&target.brain, &grandparent, &cur, ws, neutral)?;
                ancestors.push(grandparent.clone());
                cur = grandparent;
            }
            _ => return Err("ambiguous subagent ancestor chain".into()),
        }
    }

    Ok(VerifiedChildAncestry {
        root: cur,
        ancestors,
    })
}

/// Verify direct parentage, unambiguous ancestor chain, workspace membership, path safety,
/// and child transcript access policy BEFORE any ACP child disclosure or mutation.
/// Returns the verified root ancestor conversation ID for `session/list` workspace verification.
pub(super) fn verify_child_target_with_access(
    ws: &WorkspaceFilter,
    child: &str,
    target: &ChildTarget<'_>,
    neutral: &WorkspaceFilter,
    access: ChildAccess,
) -> Result<String> {
    let verified = verify_child_ancestry(ws, child, target, neutral)?;
    match access {
        ChildAccess::Snapshot => {
            verify_child_transcript(&target.brain, child)?;
        }
        ChildAccess::Completed => {
            verify_completed_child_transcript(&target.brain, child)?;
        }
    }
    Ok(verified.root)
}

/// Verify direct parentage, unambiguous ancestor chain, workspace membership, path safety,
/// and completed child transcript BEFORE any ACP child disclosure or mutation.
/// Rejecting incomplete or tool-pending children keeps running-child `session/resume` +
/// `session/prompt` fail-closed because cross-connection resume + prompt runs concurrently
/// with the active child turn, causing `step_index` collisions, lost steps, and replies
/// leaking to the owning parent.
/// Returns the verified root ancestor conversation ID for `session/list` workspace verification.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn verify_child_target(
    ws: &WorkspaceFilter,
    child: &str,
    target: &ChildTarget<'_>,
    neutral: &WorkspaceFilter,
) -> Result<String> {
    verify_child_target_with_access(ws, child, target, neutral, ChildAccess::Completed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    const ROOT_ID: &str = "11111111-1111-4111-8111-111111111111";
    const CHILD_ID: &str = "22222222-2222-4222-8222-222222222222";
    const GRANDCHILD_ID: &str = "33333333-3333-4333-8333-333333333333";
    const OTHER_ID: &str = "44444444-4444-4444-8444-444444444444";

    struct TempEnv {
        root: PathBuf,
        brain: PathBuf,
        project: PathBuf,
        other_project: PathBuf,
    }

    impl TempEnv {
        fn new(name: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "harnctl-acp-child-{name}-{}-{n}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            let root = dir.canonicalize().unwrap();
            let brain = root.join("brain");
            let project = root.join("proj with spaces");
            let other_project = root.join("other");
            fs::create_dir_all(&brain).unwrap();
            fs::create_dir_all(&project).unwrap();
            fs::create_dir_all(&other_project).unwrap();
            Self {
                root,
                brain,
                project,
                other_project,
            }
        }

        fn write_descriptor(&self, parent: &str, child: &str, uris: Value) {
            let dir = self
                .brain
                .join(parent)
                .join(".system_generated")
                .join("subagents");
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join(format!("{child}.json")),
                json!({
                    "conversationId": child,
                    "state": "SUBAGENT_STATE_ALIVE",
                    "spawnStepIndex": 1,
                    "workspaceUris": uris,
                })
                .to_string(),
            )
            .unwrap();
        }

        fn write_transcript(&self, session: &str, lines: &[Value]) {
            let dir = self
                .brain
                .join(session)
                .join(".system_generated")
                .join("logs");
            fs::create_dir_all(&dir).unwrap();
            let body = lines
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            fs::write(
                dir.join("transcript.jsonl"),
                if body.is_empty() {
                    body
                } else {
                    format!("{body}\n")
                },
            )
            .unwrap();
        }
    }

    impl Drop for TempEnv {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn completed_step(step_index: u64) -> Value {
        json!({
            "step_index": step_index,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "source": "MODEL",
            "created_at": "2026-12-20T00:00:00Z",
            "model": "gemini-4-hydrogen",
        })
    }

    fn file_uri(path: &Path) -> String {
        format!(
            "file://{}",
            path.to_str().unwrap().replace(' ', "%20")
        )
    }

    #[test]
    fn decodes_percent_encoded_file_uris_and_rejects_unsafe_uris() {
        assert_eq!(
            file_uri_to_path("file:///private/tmp/proj%20with%20spaces").unwrap(),
            "/private/tmp/proj with spaces"
        );
        for bad in [
            "https://example.com/proj",
            "file://remotehost/tmp/proj",
            "file:///tmp/../etc",
            "file:///tmp/proj?x=1",
            "file:///tmp/proj#frag",
            "file:///tmp/proj%00bad",
            "file:///tmp/proj%ZZ",
            "file:///tmp/proj%",
        ] {
            assert!(file_uri_to_path(bad).is_err(), "expected err for {bad}");
        }
    }

    #[test]
    fn workspace_uris_require_project_match_and_reject_ambiguity() {
        let ws = WorkspaceFilter::exact("/private/tmp/proj with spaces").unwrap();
        let neutral = WorkspaceFilter::exact("/private/var/empty").unwrap();
        assert!(
            verify_workspace_uris(
                &json!(["file:///private/tmp/proj%20with%20spaces", "file:///private/var/empty"]),
                &ws,
                &neutral
            )
            .is_ok()
        );
        for bad in [
            json!([]),
            json!(["file:///private/var/empty"]),
            json!(["file:///private/tmp/other"]),
            json!(["file:///private/tmp/proj%20with%20spaces", "file:///private/tmp/other"]),
        ] {
            assert!(
                verify_workspace_uris(&bad, &ws, &neutral).is_err(),
                "expected err for {bad}"
            );
        }
    }

    #[test]
    fn verifies_direct_and_grandchild_and_rejects_mismatches_ambiguity_symlinks_and_incomplete() {
        let env = TempEnv::new("verify");
        let ws = WorkspaceFilter::exact(env.project.to_str().unwrap()).unwrap();
        let other_ws = WorkspaceFilter::exact(env.other_project.to_str().unwrap()).unwrap();
        let neutral = WorkspaceFilter::exact("/private/var/empty").unwrap();
        let uris = json!([file_uri(&env.project), "file:///private/var/empty"]);

        env.write_descriptor(ROOT_ID, CHILD_ID, uris.clone());
        env.write_transcript(CHILD_ID, &[completed_step(0)]);
        env.write_descriptor(CHILD_ID, GRANDCHILD_ID, uris.clone());
        env.write_transcript(GRANDCHILD_ID, &[completed_step(0)]);

        let target_child = ChildTarget {
            parent: ROOT_ID,
            home: env.root.clone(),
            brain: env.brain.clone(),
        };
        assert_eq!(
            verify_child_target(&ws, CHILD_ID, &target_child, &neutral).unwrap(),
            ROOT_ID
        );

        let target_gc = ChildTarget {
            parent: CHILD_ID,
            home: env.root.clone(),
            brain: env.brain.clone(),
        };
        assert_eq!(
            verify_child_target(&ws, GRANDCHILD_ID, &target_gc, &neutral).unwrap(),
            ROOT_ID
        );

        // Wrong project fails closed.
        assert!(verify_child_target(&other_ws, CHILD_ID, &target_child, &neutral).is_err());

        // Mismatched parent (skipping direct parent) fails closed.
        assert!(verify_child_target(&ws, GRANDCHILD_ID, &target_child, &neutral).is_err());

        // Incomplete, running, or tool-pending child transcripts fail closed so stateless
        // cross-connection `session/resume` + `session/prompt` cannot run concurrently with an
        // active turn and cause `step_index` collisions, lost steps, or replies leaking to parent.
        env.write_transcript(
            CHILD_ID,
            &[json!({
                "step_index": 0,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "source": "SYSTEM",
                "created_at": "2026-12-20T00:00:00Z",
            })],
        );
        assert!(verify_child_target(&ws, CHILD_ID, &target_child, &neutral).is_err());

        env.write_transcript(
            CHILD_ID,
            &[json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "source": "MODEL",
                "created_at": "2026-12-20T00:00:00Z",
                "tool_calls": [{"name": "read_file"}],
            })],
        );
        assert!(verify_child_target(&ws, CHILD_ID, &target_child, &neutral).is_err());
        env.write_transcript(CHILD_ID, &[completed_step(1)]);

        // Ambiguous parent (second parent claiming GRANDCHILD_ID) fails closed.
        env.write_descriptor(OTHER_ID, GRANDCHILD_ID, uris.clone());
        assert!(verify_child_target(&ws, GRANDCHILD_ID, &target_gc, &neutral).is_err());
        fs::remove_dir_all(env.brain.join(OTHER_ID)).unwrap();

        // Different profile with matching IDs fails closed (different workspace or parent in other brain).
        let other_brain = env.root.join("other_profile_brain");
        fs::create_dir_all(
            other_brain
                .join(ROOT_ID)
                .join(".system_generated")
                .join("subagents"),
        )
        .unwrap();
        fs::write(
            other_brain
                .join(ROOT_ID)
                .join(".system_generated")
                .join("subagents")
                .join(format!("{CHILD_ID}.json")),
            json!({
                "conversationId": CHILD_ID,
                "state": "SUBAGENT_STATE_ALIVE",
                "spawnStepIndex": 1,
                "workspaceUris": [file_uri(&env.other_project)],
            })
            .to_string(),
        )
        .unwrap();
        fs::create_dir_all(
            other_brain
                .join(CHILD_ID)
                .join(".system_generated")
                .join("logs"),
        )
        .unwrap();
        fs::write(
            other_brain
                .join(CHILD_ID)
                .join(".system_generated")
                .join("logs")
                .join("transcript.jsonl"),
            format!("{}\n", completed_step(0)),
        )
        .unwrap();
        let other_profile_target = ChildTarget {
            parent: ROOT_ID,
            home: env.root.clone(),
            brain: other_brain,
        };
        assert!(verify_child_target(&ws, CHILD_ID, &other_profile_target, &neutral).is_err());

        // Symlinked directory argument fails closed.
        let brain_link = env.root.join("brain_link");
        symlink(&env.brain, &brain_link).unwrap();
        assert!(validate_safe_dir_arg(brain_link.to_str().unwrap(), "project").is_err());
        assert!(
            validate_safe_dir_arg(
                &format!("{}/../brain", env.project.to_str().unwrap()),
                "project"
            )
            .is_err()
        );
        assert!(validate_safe_dir_arg("relative/brain", "project").is_err());
    }

    #[test]
    fn resolves_authoritative_profile_and_rejects_unsafe_home_or_symlinks() {
        let env = TempEnv::new("profile");
        let home = env.root.join("home");
        let brain = home.join(".gemini").join("antigravity-cli").join("brain");
        fs::create_dir_all(&brain).unwrap();

        let (resolved_home, resolved_brain) =
            resolve_authoritative_profile_from(Some(home.as_os_str())).unwrap();
        assert_eq!(resolved_home, home);
        assert_eq!(resolved_brain, brain);

        assert!(resolve_authoritative_profile_from(None).is_err());
        assert!(resolve_authoritative_profile_from(Some(OsStr::new(""))).is_err());
        assert!(resolve_authoritative_profile_from(Some(OsStr::new("relative/home"))).is_err());
        assert!(
            resolve_authoritative_profile_from(Some(OsStr::new(&format!(
                "{}/../home",
                env.project.to_str().unwrap()
            ))))
            .is_err()
        );

        let home_link = env.root.join("home_link");
        symlink(&home, &home_link).unwrap();
        assert!(resolve_authoritative_profile_from(Some(home_link.as_os_str())).is_err());

        let symlinked_brain_home = env.root.join("symlinked_brain_home");
        fs::create_dir_all(symlinked_brain_home.join(".gemini").join("antigravity-cli")).unwrap();
        symlink(
            &brain,
            symlinked_brain_home
                .join(".gemini")
                .join("antigravity-cli")
                .join("brain"),
        )
        .unwrap();
        assert!(
            resolve_authoritative_profile_from(Some(symlinked_brain_home.as_os_str())).is_err()
        );

        let missing_brain_home = env.root.join("missing_brain_home");
        fs::create_dir_all(&missing_brain_home).unwrap();
        assert!(resolve_authoritative_profile_from(Some(missing_brain_home.as_os_str())).is_err());
    }

    #[test]
    fn snapshot_access_allows_running_children_with_valid_steps_and_fails_closed_on_bad_state() {
        let env = TempEnv::new("snapshot");
        let ws = WorkspaceFilter::exact(env.project.to_str().unwrap()).unwrap();
        let other_ws = WorkspaceFilter::exact(env.other_project.to_str().unwrap()).unwrap();
        let neutral = WorkspaceFilter::exact("/private/var/empty").unwrap();
        let uris = json!([file_uri(&env.project), "file:///private/var/empty"]);

        env.write_descriptor(ROOT_ID, CHILD_ID, uris.clone());
        env.write_descriptor(CHILD_ID, GRANDCHILD_ID, uris.clone());

        let target_child = ChildTarget {
            parent: ROOT_ID,
            home: env.root.clone(),
            brain: env.brain.clone(),
        };
        let target_gc = ChildTarget {
            parent: CHILD_ID,
            home: env.root.clone(),
            brain: env.brain.clone(),
        };

        // Pre-PLANNER_RESPONSE running transcript (SYSTEM_MESSAGE only): Snapshot succeeds, Completed fails.
        env.write_transcript(
            CHILD_ID,
            &[json!({
                "step_index": 0,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "source": "SYSTEM",
                "created_at": "2026-12-20T00:00:00Z",
            })],
        );
        assert_eq!(
            verify_child_target_with_access(
                &ws,
                CHILD_ID,
                &target_child,
                &neutral,
                ChildAccess::Snapshot,
            )
            .unwrap(),
            ROOT_ID
        );
        assert!(
            verify_child_target_with_access(
                &ws,
                CHILD_ID,
                &target_child,
                &neutral,
                ChildAccess::Completed,
            )
            .is_err()
        );

        // In-flight tool-pending PLANNER_RESPONSE on grandchild: Snapshot succeeds, Completed fails.
        env.write_transcript(
            GRANDCHILD_ID,
            &[
                json!({
                    "step_index": 0,
                    "type": "SYSTEM_MESSAGE",
                    "status": "DONE",
                    "source": "SYSTEM",
                    "created_at": "2026-12-20T00:00:00Z",
                }),
                json!({
                    "step_index": 1,
                    "type": "PLANNER_RESPONSE",
                    "status": "RUNNING",
                    "source": "MODEL",
                    "created_at": "2026-12-20T00:00:01Z",
                    "tool_calls": [{"name": "read_file"}],
                }),
            ],
        );
        assert_eq!(
            verify_child_target_with_access(
                &ws,
                GRANDCHILD_ID,
                &target_gc,
                &neutral,
                ChildAccess::Snapshot,
            )
            .unwrap(),
            ROOT_ID
        );
        assert!(
            verify_child_target_with_access(
                &ws,
                GRANDCHILD_ID,
                &target_gc,
                &neutral,
                ChildAccess::Completed,
            )
            .is_err()
        );

        // Wrong project and skipped parent fail closed even for Snapshot.
        assert!(
            verify_child_target_with_access(
                &other_ws,
                CHILD_ID,
                &target_child,
                &neutral,
                ChildAccess::Snapshot,
            )
            .is_err()
        );
        assert!(
            verify_child_target_with_access(
                &ws,
                GRANDCHILD_ID,
                &target_child,
                &neutral,
                ChildAccess::Snapshot,
            )
            .is_err()
        );

        // Empty transcript fails closed for Snapshot.
        env.write_transcript(CHILD_ID, &[]);
        assert!(
            verify_child_target_with_access(
                &ws,
                CHILD_ID,
                &target_child,
                &neutral,
                ChildAccess::Snapshot,
            )
            .is_err()
        );

        // Malformed transcript step fails closed for Snapshot.
        let tx_path = env
            .brain
            .join(CHILD_ID)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        fs::write(&tx_path, "{\"step_index\":0}\n").unwrap();
        assert!(
            verify_child_target_with_access(
                &ws,
                CHILD_ID,
                &target_child,
                &neutral,
                ChildAccess::Snapshot,
            )
            .is_err()
        );

        // Symlinked transcript.jsonl fails closed for Snapshot.
        let real_tx = env.root.join("real_transcript.jsonl");
        fs::write(
            &real_tx,
            format!(
                "{}\n",
                json!({
                    "step_index": 0,
                    "type": "SYSTEM_MESSAGE",
                    "status": "DONE",
                    "source": "SYSTEM",
                    "created_at": "2026-12-20T00:00:00Z",
                })
            ),
        )
        .unwrap();
        fs::remove_file(&tx_path).unwrap();
        symlink(&real_tx, &tx_path).unwrap();
        assert!(
            verify_child_target_with_access(
                &ws,
                CHILD_ID,
                &target_child,
                &neutral,
                ChildAccess::Snapshot,
            )
            .is_err()
        );
    }
}
