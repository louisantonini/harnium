mod cli;
use harnium::{core, harnesses};

use std::process::ExitCode;

fn main() -> ExitCode {
    if let Some(code) = harnesses::terminal::maybe_run() {
        return code;
    }
    if let Some(code) = core::supervisor::maybe_run(&[
        harnesses::claude::PRINT_SUPERVISOR,
        harnesses::codex::EXEC_SUPERVISOR,
    ]) {
        return code;
    }
    match cli::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("harnctl: {error}");
            ExitCode::FAILURE
        }
    }
}
