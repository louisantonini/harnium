#![allow(dead_code)]

#[path = "../../src/child.rs"]
pub mod child;

#[path = "../../src/harnesses/codex/interfaces"]
pub mod interfaces {
    pub mod app_server;
    pub mod daemon;
}
#[path = "../../src/harnesses/codex/bindings"]
pub mod bindings {
    pub mod decisions {
        pub mod rpc;
    }
    pub mod turn {
        pub mod rpc;
    }
    pub mod user_input {
        pub mod rpc;
    }
}

pub fn parse_version(raw: &str) -> Result<String, String> {
    let mut parts = raw.split_whitespace();
    let version = match (parts.next(), parts.next(), parts.next()) {
        (Some("codex-cli" | "codex"), Some(version), None) | (Some(version), None, None)
            if version.as_bytes()[0].is_ascii_digit() =>
        {
            version
        }
        _ => return Err("Codex returned an unrecognized version".to_owned()),
    };
    Ok(version.to_owned())
}
