use std::collections::btree_map::Entry;

use crate::{Definition, qualified};

impl Definition {
    // A list field and its string member describe the same references.
    // Keep just the member path so consumers visit each ID exactly once.
    fn member_path(&self, path: &str) -> Option<String> {
        match self.field(path)?["type"].as_str()? {
            "string" => Some(path.to_owned()),
            "array" => {
                let member = format!("{path}/*");
                (self.field(&member)?["type"] == "string").then_some(member)
            }
            _ => None,
        }
    }

    pub(super) fn normalize_references(
        &mut self,
        visible: impl Fn(&str) -> bool,
        report: &mut impl FnMut(&str, &str),
    ) {
        for (path, target) in std::mem::take(&mut self.references) {
            if !qualified(&target) || !visible(&target) {
                report(
                    &path,
                    &format!(
                        "Declare the content type {target} here or in a direct dependency and request its read right"
                    ),
                );
                continue;
            }
            let Some(member) = self.member_path(&path) else {
                report(
                    &path,
                    "Point to a string ID or list of IDs. Use * for each array member and name the target type",
                );
                continue;
            };
            match self.references.entry(member) {
                Entry::Vacant(slot) => {
                    slot.insert(target);
                }
                Entry::Occupied(slot) if slot.get() != &target => {
                    report(&path, "Choose one target type for the list and its members");
                }
                Entry::Occupied(_) => {}
            }
        }
    }

    pub(super) fn reference_target(&self, path: &str) -> Option<&str> {
        self.references
            .get(&self.member_path(path)?)
            .map(String::as_str)
    }
}
