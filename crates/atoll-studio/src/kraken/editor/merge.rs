//! Three-way reconciliation of authorized payloads. A missing value is a
//! deletion, distinct from a JSON null. Lists without stable identities
//! require a whole-list choice when both sides changed.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::child;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Conflict {
    pub path: String,
    pub base: Option<Value>,
    pub current: Option<Value>,
    pub proposed: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Merge {
    pub value: Option<Value>,
    pub conflicts: Vec<Conflict>,
}

impl Merge {
    pub(super) fn reconcile(
        base: &Value,
        current: Option<&Value>,
        proposed: &Value,
        choices: &BTreeMap<String, bool>,
    ) -> Self {
        let mut merge = Self::default();
        merge.value = merge.walk("", Some(base), current, Some(proposed), choices);
        merge
    }

    fn walk(
        &mut self,
        path: &str,
        base: Option<&Value>,
        current: Option<&Value>,
        proposed: Option<&Value>,
        choices: &BTreeMap<String, bool>,
    ) -> Option<Value> {
        if current == proposed || base == proposed {
            return current.cloned();
        }
        if base == current {
            return proposed.cloned();
        }
        if let (Some(Value::Object(b)), Some(Value::Object(c)), Some(Value::Object(p))) =
            (base, current, proposed)
        {
            let keys = b
                .keys()
                .chain(c.keys())
                .chain(p.keys())
                .collect::<BTreeSet<_>>();
            let mut fields = serde_json::Map::new();
            for key in keys {
                if let Some(value) = self.walk(
                    &child(path, key),
                    b.get(key),
                    c.get(key),
                    p.get(key),
                    choices,
                ) {
                    fields.insert(key.clone(), value);
                }
            }
            return Some(Value::Object(fields));
        }
        if let (Some(Value::Array(b)), Some(Value::Array(c)), Some(Value::Array(p))) =
            (base, current, proposed)
            && let (Some(b), Some(c), Some(p)) = (indexed(b), indexed(c), indexed(p))
            && let Some(order) = order(&b.0, &c.0, &p.0)
        {
            let mut rows = Vec::new();
            for (index, id) in order.into_iter().enumerate() {
                if let Some(row) = self.walk(
                    &format!("{path}/{index}"),
                    b.1.get(id).copied(),
                    c.1.get(id).copied(),
                    p.1.get(id).copied(),
                    choices,
                ) {
                    rows.push(row);
                }
            }
            return Some(Value::Array(rows));
        }
        if let Some(ours) = choices.get(path) {
            return if *ours { proposed } else { current }.cloned();
        }
        self.conflicts.push(Conflict {
            path: path.into(),
            base: base.cloned(),
            current: current.cloned(),
            proposed: proposed.cloned(),
        });
        current.cloned()
    }
}

type Indexed<'a> = (Vec<&'a str>, BTreeMap<&'a str, &'a Value>);

fn indexed(values: &[Value]) -> Option<Indexed<'_>> {
    let mut ids = Vec::new();
    let mut rows = BTreeMap::new();
    for row in values {
        let id = row.get("id")?.as_str().filter(|s| !s.is_empty())?;
        if rows.insert(id, row).is_some() {
            return None;
        }
        ids.push(id);
    }
    Some((ids, rows))
}

// Keep a single unambiguous order. Visit IDs deleted from that sequence too,
// so a simultaneous edit to a removed row cannot silently disappear.
fn order<'a>(base: &[&'a str], current: &[&'a str], proposed: &[&'a str]) -> Option<Vec<&'a str>> {
    let mut order = if current == proposed || proposed == base {
        current.to_vec()
    } else if current == base {
        proposed.to_vec()
    } else {
        return None;
    };
    let retained = order.iter().copied().collect::<BTreeSet<_>>();
    for (index, id) in base.iter().enumerate() {
        if !retained.contains(id) {
            order.insert(index.min(order.len()), id);
        }
    }
    Some(order)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn disjoint_fields_follow_stable_ids_through_a_reorder() {
        let b = json!({"a": 0,"rows":[{"id":"a","label":"A"},{"id":"b","label":"B"}]});
        let c = json!({"a": 2,"rows":[{"id":"b","label":"Bb"},{"id":"a","label":"A"}]});
        let p = json!({"a": 0,"rows":[{"id":"a","label":"Aa"},{"id":"b","label":"B"}]});
        let result = Merge::reconcile(&b, Some(&c), &p, &BTreeMap::new());
        assert!(result.conflicts.is_empty());
        assert_eq!(
            result.value,
            Some(json!({"a":2,"rows":[{"id":"b","label":"Bb"},{"id":"a","label":"Aa"}]}))
        );
    }

    #[test]
    fn scalar_deletion_and_ambiguous_orders_are_explicit() {
        let b = json!({"a/b": null, "list":[{"id":"a"},{"id":"b"},{"id":"c"}]});
        let c = json!({"list":[{"id":"b"},{"id":"a"},{"id":"c"}]});
        let p = json!({"a/b": 4, "list":[{"id":"b"},{"id":"c"},{"id":"a"}]});
        let result = Merge::reconcile(&b, Some(&c), &p, &BTreeMap::new());
        assert_eq!(result.conflicts.len(), 2);
        let field = &result.conflicts[0];
        assert_eq!(field.path, "/a~1b");
        assert_eq!(field.base, Some(Value::Null));
        assert_eq!(field.current, None);
        assert_eq!(field.proposed, Some(json!(4)));
        let choices = BTreeMap::from([("/a~1b".into(), true), ("/list".into(), false)]);
        let resolved = Merge::reconcile(&b, Some(&c), &p, &choices);
        assert!(resolved.conflicts.is_empty());
        assert_eq!(resolved.value, Some(json!({"a/b":4,"list":c["list"]})));
        let deleted = Merge::reconcile(&b, None, &p, &BTreeMap::new());
        assert_eq!(deleted.conflicts[0].path, "");
        assert!(deleted.value.is_none());
    }
}
