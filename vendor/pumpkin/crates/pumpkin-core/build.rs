use std::process::Command;

// The vendored crate has no Git directory of its own. The enclosing
// workspace revision identifies Atoll, not the Pumpkin sources.
const UPSTREAM: &str = "d93303e89fb90750181d11867d7492383399a1c2";

fn main() {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let rustc_version = match Command::new(rustc).arg("--version").output() {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .trim()
            .strip_prefix("rustc ")
            .unwrap_or("")
            .to_string(),
        _ => "unknown".to_string(),
    };

    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-env=GIT_HASH={}+atoll-patched", &UPSTREAM[..7]);
    println!("cargo::rustc-env=GIT_HASH_FULL={UPSTREAM}");
    println!("cargo::rustc-env=RUSTC_VERSION={rustc_version}");
}
