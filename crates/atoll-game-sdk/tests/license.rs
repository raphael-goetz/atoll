//! The SDK stays permissive: its own license and every package it depends on.
//!
//! Reads the resolved graph from `cargo metadata` for `wasm32-wasip2` and walks
//! it from this package, normal, build and dev dependencies alike. CI also runs
//! `cargo deny` with `deny-permissive.toml`; this test needs no extra tool.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    process::Command,
};

use serde_json::Value;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

/// License identifiers allowed in the SDK's tree, as in `deny-permissive.toml`.
const PERMISSIVE: [&str; 10] = [
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "BSL-1.0",
    "CC0-1.0",
    "ISC",
    "MIT",
    "Unicode-3.0",
    "Zlib",
];

type Tokens<'a> = std::iter::Peekable<std::str::SplitWhitespace<'a>>;

/// Parse SPDX choices with WITH binding tighter than AND, then OR. Consume
/// both operands even when the first one decides the result, so malformed
/// alternatives and unmatched parentheses cannot silently pass.
fn permissive(expression: &str) -> bool {
    let normalized = expression
        .replace('/', " OR ") // Cargo's legacy alternative separator
        .replace('(', " ( ")
        .replace(')', " ) ");
    let mut tokens = normalized.split_whitespace().peekable();
    choice(&mut tokens, 0) == Some(true) && tokens.next().is_none()
}

fn choice(tokens: &mut Tokens<'_>, depth: u8) -> Option<bool> {
    let mut allowed = conjunction(tokens, depth)?;
    while tokens.next_if_eq(&"OR").is_some() {
        allowed |= conjunction(tokens, depth)?;
    }
    Some(allowed)
}

fn conjunction(tokens: &mut Tokens<'_>, depth: u8) -> Option<bool> {
    let mut allowed = term(tokens, depth)?;
    while tokens.next_if_eq(&"AND").is_some() {
        allowed &= term(tokens, depth)?;
    }
    Some(allowed)
}

fn term(tokens: &mut Tokens<'_>, depth: u8) -> Option<bool> {
    if tokens.next_if_eq(&"(").is_some() {
        if depth >= 64 {
            return None;
        }
        let allowed = choice(tokens, depth + 1)?;
        tokens.next_if_eq(&")")?;
        return Some(allowed);
    }
    let license = identifier(tokens)?;
    if tokens.next_if_eq(&"WITH").is_some() {
        let exception = identifier(tokens)?;
        return Some(PERMISSIVE.contains(&format!("{license} WITH {exception}").as_str()));
    }
    Some(PERMISSIVE.contains(&license))
}

fn identifier<'a>(tokens: &mut Tokens<'a>) -> Option<&'a str> {
    tokens.next().filter(|id| {
        !matches!(*id, "WITH" | "AND" | "OR")
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-+:".contains(&c))
    })
}

#[test]
fn the_expression_check_rejects_copyleft() {
    assert!(permissive("MIT OR Apache-2.0"));
    assert!(permissive(
        "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
    ));
    assert!(permissive("(MIT OR Apache-2.0) AND Unicode-3.0"));
    assert!(permissive("MIT/Apache-2.0"));
    assert!(permissive("MIT OR GPL-3.0-only AND LGPL-2.1-only"));
    assert!(permissive("(GPL-3.0-only OR MIT) AND (ISC OR Zlib)"));
    assert!(!permissive("(MIT OR Apache-2.0) AND GPL-3.0-only"));
    assert!(!permissive("MIT AND (GPL-3.0-only OR AGPL-3.0-only)"));
    assert!(!permissive("Apache-2.0 WITH unknown-exception"));
    assert!(permissive("GPL-3.0-only OR MIT"));
    assert!(!permissive("GPL-3.0-only"));
    assert!(!permissive("MIT AND LGPL-2.1-or-later"));
    assert!(!permissive("AGPL-3.0-only"));
}

#[test]
fn malformed_expressions_do_not_gain_a_permissive_option() {
    for expression in [
        "",
        "MIT OR",
        "MIT OR ()",
        "MIT AND",
        "MIT Apache-2.0",
        "MIT)",
        "(MIT",
        "MIT OR AND",
        "MIT WITH",
    ] {
        assert!(!permissive(expression), "{expression}");
    }
}

#[test]
fn the_dependency_tree_is_free_of_gpl_code() -> Result {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--offline",
            "--filter-platform",
            "wasm32-wasip2",
            "--manifest-path",
            concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"),
        ])
        .output()?;
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout)?;
    let packages: BTreeMap<&str, &Value> = metadata["packages"]
        .as_array()
        .ok_or("no packages")?
        .iter()
        .filter_map(|package| Some((package["id"].as_str()?, package)))
        .collect();
    let nodes: BTreeMap<&str, &Value> = metadata["resolve"]["nodes"]
        .as_array()
        .ok_or("no resolve graph")?
        .iter()
        .filter_map(|node| Some((node["id"].as_str()?, node)))
        .collect();
    let root = packages
        .iter()
        .find(|(_, package)| package["name"] == "atoll-game-sdk")
        .map(|(id, _)| *id)
        .ok_or("atoll-game-sdk not in metadata")?;

    let mut seen = BTreeSet::from([root]);
    let mut queue = vec![root];
    while let Some(id) = queue.pop() {
        let node = nodes.get(id).ok_or("package missing from resolve graph")?;
        for dep in node["deps"].as_array().into_iter().flatten() {
            if let Some(dep) = dep["pkg"].as_str()
                && seen.insert(dep)
            {
                queue.push(dep);
            }
        }
    }

    let mut offenders = Vec::new();
    for id in &seen {
        let package = packages.get(id).ok_or("package missing")?;
        let name = package["name"].as_str().unwrap_or("?");
        let license = package["license"].as_str().unwrap_or("");
        if *id != root && package["source"].is_null() {
            // A path dependency would be another workspace crate, which may link Pumpkin.
            offenders.push(format!("{name}: path dependency"));
        } else if !permissive(license) {
            offenders.push(format!("{name}: {license:?}"));
        }
    }
    assert!(seen.len() > 1, "the walk found no dependencies");
    assert!(
        offenders.is_empty(),
        "non-permissive packages: {offenders:?}"
    );
    assert_eq!(
        packages[root]["license"].as_str(),
        Some("MIT OR Apache-2.0")
    );
    Ok(())
}
