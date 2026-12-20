mod cli;
mod core;
mod harnesses;

use std::process::ExitCode;

fn main() -> ExitCode {
    if let Some(code) = harnesses::claude::maybe_run_print_supervisor() {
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
