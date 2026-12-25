//! `xforge` CLI binary entry point.

use std::process::ExitCode;

fn main() -> ExitCode {
    xforge::cli::run()
}
