#[allow(dead_code)]
#[path = "../src/compatibility.rs"]
mod compatibility;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 2 {
        eprintln!("usage: compatible <harness> <version>");
        std::process::exit(2);
    }
    let harness = &args[0];
    let actual = &args[1];
    let requirement = match harness.as_str() {
        "claude" => env!("CLAUDE_REQUIREMENT"),
        "codex" => env!("CODEX_REQUIREMENT"),
        "antigravity" => env!("ANTIGRAVITY_REQUIREMENT"),
        other => {
            eprintln!("unknown harness: {other}");
            std::process::exit(2);
        }
    };
    if let Err(err) = compatibility::check(
        requirement,
        actual,
        &format!("unsupported {harness} version"),
    ) {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
