//! A minimal bundle for native tests that run before the WASM build.

use std::{fs, path::Path};

/// Return the module name so tests can also check tamper detection.
pub(super) fn studio_fixture(dir: &Path) -> String {
    let write = |ext: &str, data: &[u8]| {
        let name = format!("studio-{}.{ext}", blake3::hash(data));
        fs::write(dir.join(&name), data).unwrap();
        name
    };
    let css = write("css", b"/* fixture */");
    let js = write("js", b"");
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    // Repeated custom sections give the fixture compressible payload.
    module.extend(b"\x00\x02\x01x".repeat(128));
    let wasm = write("wasm", &module);
    let index = format!(
        r#"<!doctype html><html lang="en"><head><link rel="stylesheet" href="/{css}"><link rel="preload" href="/{wasm}"><script type="module" src="/{js}"></script></head><body></body></html>"#
    );
    fs::write(dir.join("index.html"), index).unwrap();
    js
}
