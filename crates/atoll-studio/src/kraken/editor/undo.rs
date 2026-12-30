//! Browser-memory only. One record owns one undo stack across autosaves.
//! Never apply it to a newer server edit, a different draft or a fresh route.
use std::collections::VecDeque;

use super::{fields::FormState, *};

const LIMIT: usize = 48;
const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Default, PartialEq)]
pub(super) struct Stack {
    past: VecDeque<Vec<u8>>,
    future: Vec<Vec<u8>>,
}

impl Stack {
    pub(super) fn remember(&mut self, value: &Value, form: &FormState) {
        self.future.clear();
        // Keep serialized snapshots to bound memory even for nested documents.
        let Ok(bytes) = serde_json::to_vec(&(value, form)) else {
            self.past.clear();
            return;
        };
        self.past.push_back(bytes);
        while self.past.len() > LIMIT || self.past.iter().map(Vec::len).sum::<usize>() > MAX_BYTES {
            self.past.pop_front();
        }
    }

    /// Change every step, for something that a save made in the meantime.
    pub(super) fn change(&mut self, change: &dyn Fn(&mut Value)) {
        for bytes in self.past.iter_mut().chain(&mut self.future) {
            if let Ok((mut value, mut form)) = serde_json::from_slice::<(Value, FormState)>(bytes) {
                change(&mut value);
                form.empty.values_mut().for_each(change);
                if let Ok(next) = serde_json::to_vec(&(value, form)) {
                    *bytes = next;
                }
            }
        }
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    pub(super) fn step(&mut self, current: &mut Value, form: &mut FormState, redo: bool) -> bool {
        let next = if redo {
            self.future.last()
        } else {
            self.past.back()
        };
        let Some(next) = next.and_then(|bytes| serde_json::from_slice(bytes).ok()) else {
            return false;
        };
        let Ok(old) = serde_json::to_vec(&(&*current, &*form)) else {
            return false;
        };
        if redo {
            self.future.pop();
            self.past.push_back(old);
        } else {
            self.past.pop_back();
            self.future.push(old);
        }
        (*current, *form) = next;
        true
    }
}

pub(super) struct Handoff {
    id: String,
    draft: String,
    expected: u64,
    undo: Stack,
    warnings: Vec<String>,
}

impl Handoff {
    pub(super) fn new(record: &Record, undo: Stack) -> Self {
        Self {
            id: record.id.clone(),
            draft: record.draft.clone(),
            expected: record.expected,
            undo,
            warnings: record.warnings.clone(),
        }
    }

    pub(super) fn resume(self, record: &Record) -> Option<(Stack, Vec<String>)> {
        (self.id == record.id && self.draft == record.draft && self.expected == record.expected)
            .then_some((self.undo, self.warnings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_survive_a_save_and_a_fresh_edit_forks_the_history() {
        let mut body = Body::new(json!({"name":"Apple","values":[1,2]}));
        body.set("/name", json!("Pear"));
        body.set("/values", json!([2, 1]));
        body.tick = 0;
        body.step(false);
        assert_eq!(body.payload, json!({"name":"Pear","values":[1,2]}));
        assert_eq!(body.tick, 1);
        body.step(true);
        assert_eq!(body.payload["values"], json!([2, 1]));
        body.step(false);
        body.step(false);
        assert_eq!(body.payload["name"], "Apple");
        body.set("/name", json!("Plum"));
        assert!(!body.undo.can_redo());
    }

    #[test]
    fn undo_never_crosses_a_newer_save() {
        let mut record = Record {
            id: "one".into(),
            draft: "fruit".into(),
            expected: 5,
            warnings: vec!["Check where this leads.".into()],
            ..Record::default()
        };
        let mut stack = Stack::default();
        for n in 0..=LIMIT {
            stack.remember(&json!(n), &FormState::default());
        }
        assert_eq!(stack.past.len(), LIMIT);
        let same = Handoff::new(&record, stack.clone());
        assert_eq!(same.resume(&record).unwrap().1, record.warnings);
        let stale = Handoff::new(&record, stack);
        record.expected += 1;
        assert!(stale.resume(&record).is_none());
    }
}
