//! Atoll CLI and all-in-one executable. The planned `atoll up` command brings together the control
//! plane, node agent, proxy, API, MCP server, Kraken and Studio assets.
//!
//! Roadmap steps 10, 20, 61, 94, 95 and 98.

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
