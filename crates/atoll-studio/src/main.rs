//! Studio web application built with Dioxus for client-side WebAssembly and served as static
//! assets by `atoll`.
//!
//! Roadmap steps 19, 69, 71–74, 79, 80, 86, 87 and 96.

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
