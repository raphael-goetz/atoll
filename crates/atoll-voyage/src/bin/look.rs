//! Native stills, contact sheets and art conversion for the voyage.

#[cfg(not(target_arch = "wasm32"))]
#[path = "look/mod.rs"]
mod native;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("ink") => native::ink(&args[1..]),
        Some("sheet") => native::sheet(&args[1..]),
        Some("banner" | "social") => native::banner::preview(&args),
        Some("sound") => match &args[1..] {
            [name, path] => atoll_voyage::sound::write_wav(name, path.as_ref()).map_err(Into::into),
            _ => Err("usage: look sound <cue|scene|all> OUT.wav".into()),
        },
        _ => native::preview(&args),
    };
    if let Err(error) = result {
        eprintln!("look: {error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(target_arch = "wasm32")]
fn main() {}
