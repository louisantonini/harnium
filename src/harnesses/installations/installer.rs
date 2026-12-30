use crate::core::Result;
use semver::Version;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{env, fs, path::Path};
use std::{
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const CODEX: (&str, &str) = (
    "https://raw.githubusercontent.com/openai/codex/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/scripts/install/install.sh",
    "a1b306ce2341477eb7d1394055936020e2e1e2889ef02381b2265b57b37b991d",
);
fn exec(home: &Path, program: &str) -> Command {
    let mut c = Command::new(program);
    c.env_clear()
        .env("HOME", home)
        .env("LANG", "en_US.UTF-8")
        .env(
            "PATH",
            env::join_paths([
                Path::new("/usr/bin"),
                Path::new("/bin"),
                Path::new("/usr/sbin"),
                Path::new("/sbin"),
                Path::new("/opt/homebrew/bin"),
                Path::new("/usr/local/bin"),
                &home.join(".local/bin"),
            ])
            .expect("validated home"),
        )
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(name) = env::var_os("USER") {
        c.env("USER", name);
    }
    // SAFETY: setsid is async-signal-safe. Keep all installer children off the user's terminal.
    unsafe {
        c.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    c
}
fn run(c: &mut Command, reason: &str) -> Result<()> {
    let mut child = c.spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(format!("{reason} ({status})").into())
            };
        }
        if start.elapsed() > Duration::from_secs(300) {
            // SAFETY: the live child is the leader of the private session created above.
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
            return Err("Installer timed out. Check the installation before retrying.".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
fn download(home: &Path, url: &str, file: &Path, large: bool) -> Result<()> {
    run(
        exec(home, "/usr/bin/curl")
            .args([
                "-q",
                "--fail",
                "--silent",
                "--location",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--max-time",
                if large { "240" } else { "30" },
                "--max-filesize",
                if large { "1073741824" } else { "262144" },
                "--output",
            ])
            .arg(file)
            .arg(url),
        "Could not download the official release",
    )
}

fn verify<D>(file: &Path, expected: &str) -> Result<()>
where
    D: Digest + std::io::Write,
    sha2::digest::Output<D>: std::fmt::LowerHex,
{
    let mut hash = D::new();
    std::io::copy(&mut fs::File::open(file)?, &mut hash)?;
    if format!("{:x}", hash.finalize()) != expected {
        return Err("Official download checksum mismatch".into());
    }
    Ok(())
}

fn agy_manifest() -> Result<String> {
    let os = match env::consts::OS {
        "macos" => "darwin",
        "linux" if !cfg!(target_env = "musl") => "linux",
        _ => return Err("Unsupported Antigravity platform".into()),
    };
    let arch = match env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        _ => return Err("Unsupported CPU".into()),
    };
    Ok(format!(
        "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/{os}_{arch}.json"
    ))
}

fn codex(home: &Path, output: &Path, version: &str) -> Result<()> {
    let script = home.join("install.sh");
    download(home, CODEX.0, &script, false)?;
    verify::<Sha256>(&script, CODEX.1)?;
    run(
        exec(home, "/bin/sh")
            .env("TMPDIR", home)
            .env("CODEX_NON_INTERACTIVE", "1")
            .arg(script)
            .args(["--release", version]),
        "Codex installation failed",
    )?;
    let root = home.join(".codex/packages/standalone");
    let release = root.join("current").canonicalize()?;
    let manifest = super::read_manifest(&release.join("codex-package.json"))
        .ok_or("Missing Codex manifest")?;
    if release.parent() != Some(root.join("releases").as_path())
        || manifest["version"] != version
        || manifest["entrypoint"] != "bin/codex"
        || manifest["variant"] != "codex"
    {
        return Err("Unexpected Codex release".into());
    }
    fs::rename(release, output)?;
    Ok(())
}

/// Install a specific upstream release into a new absolute directory.
/// The caller owns selection, activation and the lifetime of the resulting files.
pub fn install(output: &Path, kind: &str, target: &Version) -> Result<()> {
    if !matches!(kind, "claude" | "codex" | "antigravity")
        || !target.pre.is_empty()
        || !target.build.is_empty()
    {
        return Err("Expected a supported harness and a stable release".into());
    }
    if !output.is_absolute() || output.try_exists()? || output.is_symlink() {
        return Err("Expected a new absolute installation directory".into());
    }
    let stage = tempfile::tempdir_in(output.parent().ok_or("Missing parent")?.canonicalize()?)?;
    let home = stage.path();
    env::join_paths([home])?;
    let package = home.join("package");
    unpack(home, &package, kind, target)?;
    fs::rename(package, output)?;
    Ok(())
}

fn unpack(home: &Path, output: &Path, kind: &str, target: &Version) -> Result<()> {
    let version = target.to_string();
    if kind == "codex" {
        return codex(home, output, &version);
    }
    let metadata = home.join("manifest.json");
    let payload = home.join("download");
    let bin = output.join("bin");
    fs::create_dir_all(&bin)?;
    let executable = bin.join(super::command(kind));
    match kind {
        "claude" => {
            let base = format!("https://downloads.claude.ai/claude-code-releases/{version}");
            let os = if cfg!(target_os = "macos") {
                "darwin"
            } else {
                "linux"
            };
            let arch = match env::consts::ARCH {
                "x86_64" => "x64",
                "aarch64" => "arm64",
                _ => return Err("Unsupported CPU".into()),
            };
            let suffix = if cfg!(target_env = "musl") {
                "-musl"
            } else {
                ""
            };
            let platform = format!("{os}-{arch}{suffix}");
            download(home, &format!("{base}/manifest.json"), &metadata, false)?;
            let doc: Value = serde_json::from_slice(&fs::read(metadata)?)?;
            let entry = &doc["platforms"][&platform];
            if doc["version"] != version || entry["binary"] != "claude" {
                return Err("No matching Claude Code release".into());
            }
            download(home, &format!("{base}/{platform}/claude"), &payload, true)?;
            verify::<Sha256>(
                &payload,
                entry["checksum"]
                    .as_str()
                    .ok_or("Missing Claude checksum")?,
            )?;
            fs::rename(payload, &executable)?;
        }
        "antigravity" => {
            download(home, &agy_manifest()?, &metadata, false)?;
            let doc: Value = serde_json::from_slice(&fs::read(metadata)?)?;
            let url = doc["url"].as_str().ok_or("Missing Google release URL")?;
            if doc["version"] != version
                || !url.starts_with(&format!(
                    "https://storage.googleapis.com/antigravity-public/antigravity-cli/{version}-"
                ))
                || !url.ends_with(".tar.gz")
            {
                return Err("Google no longer offers the selected Antigravity release. Check for updates again.".into());
            }
            download(home, url, &payload, true)?;
            verify::<sha2::Sha512>(
                &payload,
                doc["sha512"].as_str().ok_or("Missing Google checksum")?,
            )?;
            run(
                exec(home, "/usr/bin/tar")
                    .arg("-xzOf")
                    .arg(payload)
                    .arg("antigravity")
                    .stdout(fs::File::create(&executable)?),
                "Antigravity extraction failed",
            )?;
        }
        _ => return Err("Unsupported harness".into()),
    }
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(executable, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn parse(kind: &str, data: &[u8]) -> Option<String> {
    let doc: Value = serde_json::from_slice(data).ok()?;
    let v = doc["version"].as_str()?;
    let v = match kind {
        "codex" if doc["name"] == "@openai/codex" => v,
        "claude" if doc["name"] == "@anthropic-ai/claude-code" => v,
        "antigravity"
            if doc["url"].as_str()?.starts_with(
                "https://storage.googleapis.com/antigravity-public/antigravity-cli/",
            ) && doc["sha512"].as_str()?.len() == 128 =>
        {
            v
        }
        _ => return None,
    };
    let mut parts = v.split('.');
    for _ in 0..3 {
        let part = parts.next()?;
        if part.parse::<u64>().ok()?.to_string() != part {
            return None;
        }
    }
    parts.next().is_none().then(|| v.to_owned())
}

/// Query the upstream registry for its latest stable release.
pub fn latest(kind: &str) -> Option<String> {
    let google;
    let url = match kind {
        "codex" => "https://registry.npmjs.org/@openai%2fcodex/latest",
        "claude" => "https://registry.npmjs.org/@anthropic-ai%2fclaude-code/latest",
        "antigravity" => {
            google = agy_manifest().ok()?;
            google.as_str()
        }
        _ => return None,
    };
    let output = std::process::Command::new("/usr/bin/curl")
        .env_clear()
        .args([
            "-q",
            "--silent",
            "--fail",
            "--max-time",
            "5",
            "--max-filesize",
            "262144",
            url,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse(kind, &output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn stable_matching_packages_only() {
        for (kind, name) in [
            ("codex", "@openai/codex"),
            ("claude", "@anthropic-ai/claude-code"),
        ] {
            for v in [
                "1.2.3",
                "1.2",
                "1.2.3-beta",
                "1.2.3+build",
                "1.2.3.4",
                "01.2.3",
                "1.2.3;exit",
            ] {
                assert_eq!(
                    parse(
                        kind,
                        json!({"name":name,"version":v}).to_string().as_bytes()
                    )
                    .is_some(),
                    v == "1.2.3"
                );
            }
        }
        let doc=json!({"version":"1.6.4","url":"https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.4-123/cli.tar.gz","sha512":"a".repeat(128)}).to_string();
        let data = doc.as_bytes();
        assert_eq!(parse("antigravity", data).as_deref(), Some("1.6.4"));
        assert_eq!(parse("codex", data), None);
    }
}
