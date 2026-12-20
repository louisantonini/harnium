mod cli;
mod core;
mod harnesses;

use std::process::ExitCode;

fn main() -> ExitCode {
    match cli::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("harnctl: {error}");
            ExitCode::FAILURE
        }
    }
}
