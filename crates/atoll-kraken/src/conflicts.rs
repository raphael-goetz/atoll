use std::collections::BTreeSet;

use serde_json::{Value, json};

/// Report only divergent edits to the same field. The empty pointer denotes
/// the whole entry, including a deletion racing an edit. Return these values
/// only to editors authorized to read all three revisions.
pub(crate) fn fields(
    base: Option<&Value>,
    current: Option<&Value>,
    proposed: Option<&Value>,
) -> Vec<Value> {
    let mut conflicts = Vec::new();
    compare("", base, current, proposed, &mut conflicts);
    conflicts
}

fn compare(
    path: &str,
    base: Option<&Value>,
    current: Option<&Value>,
    proposed: Option<&Value>,
    conflicts: &mut Vec<Value>,
) {
    if current == proposed || base == current || base == proposed {
        return;
    }
    match (base, current, proposed) {
        (Some(Value::Object(b)), Some(Value::Object(c)), Some(Value::Object(p))) => {
            let keys: BTreeSet<_> = b.keys().chain(c.keys()).chain(p.keys()).collect();
            for key in keys {
                let escaped = key.replace('~', "~0").replace('/', "~1");
                compare(
                    &format!("{path}/{escaped}"),
                    b.get(key),
                    c.get(key),
                    p.get(key),
                    conflicts,
                );
            }
        }
        // Index pointers are unambiguous only if the stable IDs still align.
        (Some(Value::Array(b)), Some(Value::Array(c)), Some(Value::Array(p)))
            if aligned(b, c, p) =>
        {
            for i in 0..b.len() {
                compare(
                    &format!("{path}/{i}"),
                    b.get(i),
                    c.get(i),
                    p.get(i),
                    conflicts,
                );
            }
        }
        _ => {
            let mut field = json!({
                "path": path, "base": base, "current": current, "proposed": proposed,
            });
            let missing: Vec<_> = [("base", base), ("current", current), ("proposed", proposed)]
                .into_iter()
                .filter_map(|(name, value)| value.is_none().then_some(name))
                .collect();
            if !missing.is_empty() {
                field["missing"] = json!(missing);
            }
            conflicts.push(field);
        }
    }
}

fn aligned(base: &[Value], current: &[Value], proposed: &[Value]) -> bool {
    let mut seen = BTreeSet::new();
    base.len() == current.len()
        && base.len() == proposed.len()
        && base.iter().enumerate().all(|(i, item)| {
            item.get("id").and_then(Value::as_str).is_some_and(|id| {
                seen.insert(id) && current[i]["id"] == id && proposed[i]["id"] == id
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_independent_and_identical_changes_and_escapes_paths() {
        let base = json!({"payload": {"a~/b": 1, "other": 1}, "key": "hub:a"});
        let current = json!({"payload": {"a~/b": 2, "other": 1, "same": true}, "key": "hub:b"});
        let proposed = json!({"payload": {"a~/b": 3, "other": 2, "same": true}, "key": "hub:a"});
        assert_eq!(
            fields(Some(&base), Some(&current), Some(&proposed)),
            [json!({"path": "/payload/a~0~1b", "base": 1, "current": 2, "proposed": 3})]
        );
    }

    #[test]
    fn distinguishes_deleted_entries_and_fields_from_null() {
        let base = json!({"payload": null});
        let current = json!({"payload": 2});
        let removed = fields(Some(&base), Some(&current), None);
        assert_eq!(removed[0]["path"], "");
        assert_eq!(removed[0]["missing"], json!(["proposed"]));
        assert_eq!(
            fields(Some(&base), Some(&json!({})), Some(&current)),
            [
                json!({"path": "/payload", "base": null, "current": null, "proposed": 2, "missing": ["current"]})
            ]
        );
    }

    #[test]
    fn treats_reordered_collections_as_a_single_conflict() {
        let base = json!({"payload": [{"id":"a","x":1}, {"id":"b"}]});
        let current = json!({"payload": [{"id":"a","x":2}, {"id":"b"}]});
        let proposed = json!({"payload": [{"id":"a","x":3}, {"id":"b"}]});
        let reordered = json!({"payload": [{"id":"b"}, {"id":"a","x":1}]});
        let conflicts = fields(Some(&base), Some(&current), Some(&reordered));
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0]["path"], "/payload");
        assert_eq!(
            fields(Some(&base), Some(&current), Some(&proposed))[0]["path"],
            "/payload/0/x"
        );
    }
}
