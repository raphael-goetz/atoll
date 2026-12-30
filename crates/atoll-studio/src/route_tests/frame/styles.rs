//! Studio only allows same-origin stylesheets. A whole style attribute is
//! blocked at runtime even when it looks right in a native HTML snapshot.
use std::{fs, io, path::Path};

fn whole_styles(source: &str) -> Vec<usize> {
    let lines = source.match_indices("style").filter_map(|(start, key)| {
        let before = &source[..start];
        let after = &source[start + key.len()..];
        if before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-')) {
            return None;
        }
        let after = if before.ends_with('"') {
            after.strip_prefix('"')?
        } else {
            after
        };
        let value = after.trim_start().strip_prefix(':')?;
        (!value.starts_with(':')).then(|| before.matches('\n').count() + 1)
    });
    lines.collect()
}

type Find = fn(&str) -> Vec<usize>;

/// Every line that `find` names in the sources of Studio and the shared parts.
pub(super) fn audit(find: Find) -> io::Result<Vec<String>> {
    let studio = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for root in ["src", "../atoll-ui/src"] {
        check_tree(&studio.join(root), find, &mut found)?;
    }
    Ok(found)
}

fn check_tree(path: &Path, find: Find, found: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            check_tree(&path, find, found)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let source = fs::read_to_string(&path)?;
            for line in find(&source) {
                found.push(format!("{} at line {line}", path.display()));
            }
        }
    }
    Ok(())
}

#[test]
fn studio_and_shared_parts_only_set_individual_style_properties() -> io::Result<()> {
    let bad = ["style", " : value, ", "\"style\"", ": value"].concat();
    assert_eq!(whole_styles(&bad).len(), 2);
    assert!(whole_styles("style::CSS list-style:none font_style: v").is_empty());
    let blocked = audit(whole_styles)?;
    assert!(
        blocked.is_empty(),
        "Use a CSS property or class in {}",
        blocked.join(", ")
    );
    Ok(())
}
