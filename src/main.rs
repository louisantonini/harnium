mod cli;
mod compatibility;
mod core;
mod harnesses;

use std::process::ExitCode;

fn main() -> ExitCode {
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
