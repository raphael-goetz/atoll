//! Game server runtime combining Pumpkin through `atoll-pumpkin` with distro features, custom
//! content and the game host.
//!
//! Roadmap steps 8, 16, 23–29, 34–50 and 91.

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
