//! Rust development automation invoked through `cargo xtask`.
//!
//! Roadmap step 5.
//! Future tasks may support CI (step 6), benchmarks (step 30) and packaging (step 98).

use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::args_os().skip(1).eq(["--version"]) {
        println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    eprintln!(
        "{} is a stub. Only --version is available.",
        env!("CARGO_PKG_NAME")
    );
    ExitCode::FAILURE
}
