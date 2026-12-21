use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tungstenite::{Message, WebSocket};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        // Keep path short so Unix domain socket paths stay under macOS sun_path limit (104 bytes).
        let dir = PathBuf::from("/tmp").join(format!(
            "hc-vp-{prefix}-{}-{n}-{:x}",
            std::process::id(),
            nanos % 0xffff_ffff
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod temp dir");
        Self(fs::canonicalize(&dir).expect("canonicalize temp dir"))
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

fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        let mut entries: Vec<_> = fs::read_dir(cur)
            .expect("read dir")
            .map(|e| e.expect("dir entry").path())
            .collect();
        entries.sort();
        for path in entries {
            let rel = path.strip_prefix(base).expect("relative").to_path_buf();
            let meta = fs::symlink_metadata(&path).expect("metadata");
            if meta.is_dir() {
                out.insert(rel, None);
                walk(base, &path, out);
            } else {
                out.insert(rel, Some(fs::read(&path).expect("read file")));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn write_fake_codex_script(bin_dir: &Path, log_file: &Path, version_output: &str, exit_code: i32) {
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

log_file = Path({log_path:?})
args = sys.argv[1:]
entry = {{
    "args": args,
    "cwd": os.path.realpath(os.getcwd()),
    "codex_home": os.environ.get("CODEX_HOME"),
    "home": os.environ.get("HOME"),
    "tmpdir": os.environ.get("TMPDIR"),
}}
with log_file.open("a", encoding="utf-8") as fh:
    fh.write(json.dumps(entry) + "\n")

if args == ["--version"]:
    codex_home = os.environ.get("CODEX_HOME")
    if codex_home:
        arg0_dir = Path(codex_home) / "tmp" / "arg0-macos" / "codex-arg0-sim"
        arg0_dir.mkdir(parents=True, exist_ok=True)
        (arg0_dir / ".lock").write_text("", encoding="utf-8")
        (arg0_dir / "apply_patch").write_text("sim", encoding="utf-8")
    sys.stderr.write("WARNING: proceeding, even though we could not create PATH aliases\n")
    sys.stdout.write({version_output:?})
    sys.exit({exit_code})

if args[:3] == ["app-server", "--listen", "stdio://"]:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        if method == "initialize":
            sys.stdout.write(json.dumps({{
                "id": mid,
                "result": {{
                    "userAgent": "codex/0.179.0",
                    "codexHome": os.environ.get("CODEX_HOME", ""),
                    "platformFamily": "unix",
                    "platformOs": "macos",
                }},
            }}) + "\n")
            sys.stdout.flush()
        elif method == "model/list":
            sys.stdout.write(json.dumps({{
                "id": mid,
                "result": {{"data": [], "nextCursor": None}},
            }}) + "\n")
            sys.stdout.flush()
    sys.exit(0)

sys.exit(99)
"#,
        log_path = log_file,
        version_output = version_output,
        exit_code = exit_code,
    );
    let bin = bin_dir.join("codex");
    fs::write(&bin, script).expect("write fake codex");
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).expect("chmod fake codex");
}

fn run_harnctl(
    bin_dir: &Path,
    home: &Path,
    codex_home: &Path,
    tmpdir: &Path,
    cwd: &Path,
    args: &[&str],
) -> Output {
    Command::new(env!("CARGO_BIN_EXE_harnctl"))
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin_dir.display()))
        .env("HOME", home)
        .env("CODEX_HOME", codex_home)
        .env("TMPDIR", tmpdir)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run harnctl")
}

fn spawn_mock_ws_server<F>(socket_path: &Path, handler: F) -> thread::JoinHandle<()>
where
    F: FnOnce(WebSocket<UnixStream>) + Send + 'static,
{
    let listener = UnixListener::bind(socket_path).expect("bind mock unix socket");
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600)).expect("chmod 0600 socket");
    thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            if let Ok(ws) = tungstenite::accept(stream) {
                handler(ws);
            }
        }
    })
}

fn read_json(ws: &mut WebSocket<UnixStream>) -> Value {
    loop {
        match ws.read().expect("read ws frame") {
            Message::Text(text) => return serde_json::from_str(&text).expect("parse json"),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected ws frame: {other:?}"),
        }
    }
}

fn write_json(ws: &mut WebSocket<UnixStream>, value: &Value) {
    ws.send(Message::text(value.to_string()))
        .expect("send ws text");
}

fn serve_status_once(socket_path: &Path) -> thread::JoinHandle<()> {
    spawn_mock_ws_server(socket_path, |mut ws| {
        let init = read_json(&mut ws);
        assert_eq!(init["method"], "initialize");
        write_json(
            &mut ws,
            &json!({
                "id": init["id"],
                "result": {
                    "userAgent": "codex_app_server_daemon/0.179.0 (macOS; arm64)",
                    "codexHome": "/tmp/mock-codex-home",
                    "platformFamily": "unix",
                    "platformOs": "macos"
                }
            }),
        );
        let initialized = read_json(&mut ws);
        assert_eq!(initialized["method"], "initialized");

        let read_req = read_json(&mut ws);
        assert_eq!(read_req["method"], "thread/read");
        write_json(
            &mut ws,
            &json!({
                "id": read_req["id"],
                "result": {
                    "thread": {
                        "id": "019d0000-0000-7000-8000-000000000001",
                        "ephemeral": false,
                        "status": { "type": "idle" }
                    }
                }
            }),
        );

        let turns_req = read_json(&mut ws);
        assert_eq!(turns_req["method"], "thread/turns/list");
        write_json(
            &mut ws,
            &json!({
                "id": turns_req["id"],
                "result": {
                    "data": [],
                    "nextCursor": null,
                    "backwardsCursor": null
                }
            }),
        );
        let _ = ws.close(None);
    })
}

fn read_log_entries(log_file: &Path) -> Vec<Value> {
    let raw = fs::read_to_string(log_file).expect("read log file");
    raw.lines()
        .map(|line| serde_json::from_str(line).expect("parse log json"))
        .collect()
}

#[test]
fn version_probe_isolates_only_version_and_preserves_both_tmpdir_layouts() {
    for inside_tmpdir in [false, true] {
        let work = TempDir::new(if inside_tmpdir { "in" } else { "out" });
        let bin_dir = work.path().join("bin");
        let tmp_dir = work.path().join("tmp");
        let project_dir = work.path().join("project");
        let home_dir = if inside_tmpdir {
            tmp_dir.join("home")
        } else {
            work.path().join("home")
        };
        let codex_home = if inside_tmpdir {
            tmp_dir.join(".codex")
        } else {
            work.path().join("codex-home")
        };
        for d in [&bin_dir, &tmp_dir, &project_dir, &home_dir, &codex_home] {
            fs::create_dir_all(d).expect("create test dir");
        }

        let tid = "019d0000-0000-7000-8000-000000000001";
        let sessions = codex_home.join("sessions/2026/01/01");
        fs::create_dir_all(&sessions).expect("create sessions dir");
        let rollout_file = sessions.join(format!("rollout-2026-01-01T00-00-00-{tid}.jsonl"));
        fs::write(
            &rollout_file,
            format!(
                "{}\n",
                json!({"timestamp":"2026-01-01T00:00:00.000Z","type":"session_meta","payload":{"id":tid}})
            ),
        )
        .expect("write rollout");

        // Pre-existing file under CODEX_HOME/tmp must never be deleted or modified.
        let keep_dir = codex_home.join("tmp/arg0-macos/existing");
        fs::create_dir_all(&keep_dir).expect("create existing tmp dir");
        let keep_file = keep_dir.join("keep.txt");
        fs::write(&keep_file, "preserve-me\n").expect("write keep file");

        let log_file = work.path().join("calls.jsonl");
        write_fake_codex_script(&bin_dir, &log_file, "codex-cli 0.179.0\n", 0);

        let before_codex_home = snapshot_tree(&codex_home);
        let before_tmp = snapshot_tree(&tmp_dir);

        let codex_home_str = codex_home.to_str().unwrap();
        let rollout_str = rollout_file.to_str().unwrap();
        let proj_str = project_dir.to_str().unwrap();

        // Repeat reads across discovery, rollout, process, and daemon socket interfaces.
        for _ in 0..2 {
            let out = run_harnctl(
                &bin_dir,
                &home_dir,
                &codex_home,
                &tmp_dir,
                &project_dir,
                &["codex", "bindings"],
            );
            assert!(out.status.success(), "bindings failed: {}", String::from_utf8_lossy(&out.stderr));

            let out = run_harnctl(
                &bin_dir,
                &home_dir,
                &codex_home,
                &tmp_dir,
                &project_dir,
                &["codex", "--trace", "rollout", "session", "identity", "--file", rollout_str],
            );
            assert!(out.status.success(), "rollout failed: {}", String::from_utf8_lossy(&out.stderr));
            let trace: Value =
                serde_json::from_str(std::str::from_utf8(&out.stderr).unwrap().trim())
                    .expect("stderr trace must remain clean JSON without WARNING leakage");
            assert_eq!(trace["binding"], "session.rollout.identity");

            let out = run_harnctl(
                &bin_dir,
                &home_dir,
                &codex_home,
                &tmp_dir,
                &project_dir,
                &["codex", "process", "thread", "writer", "--codex-home", codex_home_str, "--thread", tid],
            );
            assert!(out.status.success(), "thread writer failed: {}", String::from_utf8_lossy(&out.stderr));

            let out = run_harnctl(
                &bin_dir,
                &home_dir,
                &codex_home,
                &tmp_dir,
                &project_dir,
                &["codex", "process", "instance", "list", "--codex-home", codex_home_str],
            );
            assert!(out.status.success(), "process list failed: {}", String::from_utf8_lossy(&out.stderr));

            let sock_dir = TempDir::new("sock");
            let sock = sock_dir.path().join("daemon.sock");
            let server = serve_status_once(&sock);
            let out = run_harnctl(
                &bin_dir,
                &home_dir,
                &codex_home,
                &tmp_dir,
                &project_dir,
                &[
                    "codex",
                    "app-server",
                    "turn",
                    "status",
                    "--socket",
                    sock.to_str().unwrap(),
                    "--thread",
                    tid,
                ],
            );
            server.join().expect("server thread");
            assert!(out.status.success(), "socket read failed: {}", String::from_utf8_lossy(&out.stderr));
        }

        assert_eq!(
            snapshot_tree(&codex_home),
            before_codex_home,
            "CODEX_HOME modified (inside_tmpdir={inside_tmpdir})"
        );
        assert_eq!(
            snapshot_tree(&tmp_dir),
            before_tmp,
            "TMPDIR has leftover probe residue (inside_tmpdir={inside_tmpdir})"
        );

        // Now run a real app-server call and verify ONLY --version was isolated while the real call
        // kept the caller's CODEX_HOME and TMPDIR.
        let out = run_harnctl(
            &bin_dir,
            &home_dir,
            &codex_home,
            &tmp_dir,
            &project_dir,
            &["codex", "app-server", "model", "list", "--project", proj_str],
        );
        assert!(out.status.success(), "app-server model list failed: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(snapshot_tree(&codex_home), before_codex_home);
        assert_eq!(snapshot_tree(&tmp_dir), before_tmp);

        let entries = read_log_entries(&log_file);
        let version_calls: Vec<_> = entries
            .iter()
            .filter(|e| e["args"] == json!(["--version"]))
            .collect();
        let real_calls: Vec<_> = entries
            .iter()
            .filter(|e| e["args"] != json!(["--version"]))
            .collect();
        assert_eq!(version_calls.len(), 11);
        assert_eq!(real_calls.len(), 1);

        let orig_codex_home = fs::canonicalize(&codex_home).unwrap();
        let orig_home = fs::canonicalize(&home_dir).unwrap();
        let orig_tmp = fs::canonicalize(&tmp_dir).unwrap();
        let orig_proj = fs::canonicalize(&project_dir).unwrap();

        for call in version_calls {
            let probe_codex_home = PathBuf::from(call["codex_home"].as_str().unwrap());
            let probe_home = PathBuf::from(call["home"].as_str().unwrap());
            let probe_tmp = PathBuf::from(call["tmpdir"].as_str().unwrap());
            let probe_cwd = PathBuf::from(call["cwd"].as_str().unwrap());
            assert_ne!(probe_codex_home, orig_codex_home);
            assert_ne!(probe_home, orig_home);
            assert_ne!(probe_tmp, orig_tmp);
            assert_ne!(probe_cwd, orig_proj);
            assert!(probe_codex_home.starts_with(&probe_tmp));
            assert!(probe_tmp.starts_with(&orig_tmp));
            assert!(!probe_tmp.exists(), "probe scope should be removed after exit");
        }

        let real_call = real_calls[0];
        assert_eq!(
            PathBuf::from(real_call["codex_home"].as_str().unwrap()),
            orig_codex_home
        );
        assert_eq!(
            PathBuf::from(real_call["tmpdir"].as_str().unwrap()),
            orig_tmp
        );
    }
}

#[test]
fn version_probe_preserves_missing_malformed_mismatch_and_unwritable_tmpdir_failures() {
    let tid = "019d0000-0000-7000-8000-000000000001";

    // 1. Missing codex binary on PATH fails closed.
    {
        let work = TempDir::new("missing");
        let empty_bin = work.path().join("empty-bin");
        let tmp_dir = work.path().join("tmp");
        let home_dir = work.path().join("home");
        let codex_home = work.path().join("codex-home");
        let sessions = codex_home.join("sessions");
        for d in [&empty_bin, &tmp_dir, &home_dir, &sessions] {
            fs::create_dir_all(d).expect("create dir");
        }
        let rollout_file = sessions.join(format!("rollout-{tid}.jsonl"));
        fs::write(&rollout_file, format!("{}\n", json!({"type":"session_meta","payload":{"id":tid}}))).unwrap();
        let before_ch = snapshot_tree(&codex_home);
        let before_tmp = snapshot_tree(&tmp_dir);

        let out = run_harnctl(
            &empty_bin,
            &home_dir,
            &codex_home,
            &tmp_dir,
            work.path(),
            &["codex", "rollout", "session", "identity", "--file", rollout_file.to_str().unwrap()],
        );
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(!out.stderr.is_empty());
        assert_eq!(snapshot_tree(&codex_home), before_ch);
        assert_eq!(snapshot_tree(&tmp_dir), before_tmp);
    }

    // 2. Non-zero exit from codex --version fails closed and preserves failure context.
    {
        let work = TempDir::new("exit1");
        let bin_dir = work.path().join("bin");
        let tmp_dir = work.path().join("tmp");
        let home_dir = work.path().join("home");
        let codex_home = work.path().join("codex-home");
        let sessions = codex_home.join("sessions");
        for d in [&bin_dir, &tmp_dir, &home_dir, &sessions] {
            fs::create_dir_all(d).expect("create dir");
        }
        let rollout_file = sessions.join(format!("rollout-{tid}.jsonl"));
        fs::write(&rollout_file, format!("{}\n", json!({"type":"session_meta","payload":{"id":tid}}))).unwrap();
        let log_file = work.path().join("calls.jsonl");
        write_fake_codex_script(&bin_dir, &log_file, "", 1);
        let before_ch = snapshot_tree(&codex_home);
        let before_tmp = snapshot_tree(&tmp_dir);

        let out = run_harnctl(
            &bin_dir,
            &home_dir,
            &codex_home,
            &tmp_dir,
            work.path(),
            &["codex", "rollout", "session", "identity", "--file", rollout_file.to_str().unwrap()],
        );
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("codex --version failed"), "stderr: {stderr}");
        assert_eq!(snapshot_tree(&codex_home), before_ch);
        assert_eq!(snapshot_tree(&tmp_dir), before_tmp);
    }

    // 3. Malformed version outputs fail closed.
    for bad_out in ["", "garbage\n", "codex-cli 0.179.0 extra\n"] {
        let work = TempDir::new("badver");
        let bin_dir = work.path().join("bin");
        let tmp_dir = work.path().join("tmp");
        let home_dir = work.path().join("home");
        let codex_home = work.path().join("codex-home");
        let sessions = codex_home.join("sessions");
        for d in [&bin_dir, &tmp_dir, &home_dir, &sessions] {
            fs::create_dir_all(d).expect("create dir");
        }
        let rollout_file = sessions.join(format!("rollout-{tid}.jsonl"));
        fs::write(&rollout_file, format!("{}\n", json!({"type":"session_meta","payload":{"id":tid}}))).unwrap();
        let log_file = work.path().join("calls.jsonl");
        write_fake_codex_script(&bin_dir, &log_file, bad_out, 0);
        let before_ch = snapshot_tree(&codex_home);
        let before_tmp = snapshot_tree(&tmp_dir);

        let out = run_harnctl(
            &bin_dir,
            &home_dir,
            &codex_home,
            &tmp_dir,
            work.path(),
            &["codex", "rollout", "session", "identity", "--file", rollout_file.to_str().unwrap()],
        );
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("Codex returned an unrecognized version"),
            "stderr: {stderr}"
        );
        assert_eq!(snapshot_tree(&codex_home), before_ch);
        assert_eq!(snapshot_tree(&tmp_dir), before_tmp);
    }

    // 4. Version mismatch fails closed on rollout, process, and socket reads, and marks bindings unavailable.
    {
        let work = TempDir::new("mismatch");
        let bin_dir = work.path().join("bin");
        let tmp_dir = work.path().join("tmp");
        let home_dir = work.path().join("home");
        let codex_home = work.path().join("codex-home");
        let sessions = codex_home.join("sessions");
        for d in [&bin_dir, &tmp_dir, &home_dir, &sessions] {
            fs::create_dir_all(d).expect("create dir");
        }
        let rollout_file = sessions.join(format!("rollout-{tid}.jsonl"));
        fs::write(&rollout_file, format!("{}\n", json!({"type":"session_meta","payload":{"id":tid}}))).unwrap();
        let log_file = work.path().join("calls.jsonl");
        write_fake_codex_script(&bin_dir, &log_file, "codex-cli 0.178.0\n", 0);
        let before_ch = snapshot_tree(&codex_home);
        let before_tmp = snapshot_tree(&tmp_dir);

        let missing_sock = work.path().join("missing.sock");
        for args in [
            vec!["codex", "rollout", "session", "identity", "--file", rollout_file.to_str().unwrap()],
            vec!["codex", "process", "thread", "writer", "--codex-home", codex_home.to_str().unwrap(), "--thread", tid],
            vec!["codex", "process", "instance", "list", "--codex-home", codex_home.to_str().unwrap()],
            vec!["codex", "process", "instance", "list", "--pid", "12345"],
            vec!["codex", "app-server", "turn", "status", "--socket", missing_sock.to_str().unwrap(), "--thread", tid],
        ] {
            let out = run_harnctl(&bin_dir, &home_dir, &codex_home, &tmp_dir, work.path(), &args);
            assert!(!out.status.success(), "expected failure for {args:?}");
            assert!(out.stdout.is_empty());
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("unsupported Codex revision 0.178.0"),
                "unexpected stderr for {args:?}: {stderr}"
            );
        }

        let bindings_out = run_harnctl(
            &bin_dir,
            &home_dir,
            &codex_home,
            &tmp_dir,
            work.path(),
            &["codex", "bindings"],
        );
        assert!(bindings_out.status.success());
        let caps: Value = serde_json::from_slice(&bindings_out.stdout).unwrap();
        assert_eq!(caps["result"]["installed_version"], "0.178.0");
        assert_eq!(caps["result"]["version_match"], false);
        assert_eq!(caps["result"]["interfaces"]["rollout"]["session.rollout.identity"]["available"], false);
        assert_eq!(caps["result"]["interfaces"]["process"]["instance.process.list"]["available"], false);
        assert_eq!(caps["result"]["interfaces"]["app-server"]["protocol.turn.status"]["available"], false);

        assert_eq!(snapshot_tree(&codex_home), before_ch);
        assert_eq!(snapshot_tree(&tmp_dir), before_tmp);
    }

    // 5. Non-existent TMPDIR must fail closed without invoking codex in caller's CODEX_HOME.
    {
        let work = TempDir::new("badtmp");
        let bin_dir = work.path().join("bin");
        let home_dir = work.path().join("home");
        let codex_home = work.path().join("codex-home");
        let sessions = codex_home.join("sessions");
        for d in [&bin_dir, &home_dir, &sessions] {
            fs::create_dir_all(d).expect("create dir");
        }
        let rollout_file = sessions.join(format!("rollout-{tid}.jsonl"));
        fs::write(&rollout_file, format!("{}\n", json!({"type":"session_meta","payload":{"id":tid}}))).unwrap();
        let log_file = work.path().join("calls.jsonl");
        write_fake_codex_script(&bin_dir, &log_file, "codex-cli 0.179.0\n", 0);
        let bad_tmp = work.path().join("does-not-exist");
        let before_ch = snapshot_tree(&codex_home);

        let out = run_harnctl(
            &bin_dir,
            &home_dir,
            &codex_home,
            &bad_tmp,
            work.path(),
            &["codex", "rollout", "session", "identity", "--file", rollout_file.to_str().unwrap()],
        );
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(!log_file.exists(), "codex must never run unisolated when TMPDIR probe scope fails");
        assert_eq!(snapshot_tree(&codex_home), before_ch);
    }
}
