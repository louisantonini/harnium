use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

pub const CLAUDE_TEST_VERSION: &str = "2.1.358";

pub fn install_version_only_claude(bin_dir: &Path) {
    fs::create_dir_all(bin_dir).unwrap();
    let bin = bin_dir.join("claude");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{CLAUDE_TEST_VERSION} (Claude Code)'; exit 0; fi\nexit 99\n"
    );
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
}

mod agents;
mod auth;
mod discover;
mod mcp_get;
mod stream_json;
mod transcript;
