//! A right belongs to one installed part. Staff hold it by its name, so a
//! second part must not be able to answer to that name.

use std::collections::BTreeSet;

use crate::{Draft, Kind, Manifest, Problem, Problems};

// The part's own ID and everything that it provides.
fn within(right: &str, owner: &Manifest) -> bool {
    std::iter::once(&owner.id)
        .chain(owner.provide.iter().map(|(_, item)| &item.id))
        .any(|name| {
            right
                .strip_prefix(name.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
}

/// The names that operations, events and facts of this part introduce. A
/// right of Atoll or of a direct dependency stays with its owner.
pub(super) fn check(
    scope: &super::Scope<'_>,
    set: &[&Draft],
    errors: &mut Problems,
) -> BTreeSet<String> {
    let host: BTreeSet<_> = scope
        .host
        .values()
        .filter_map(|item| item.right.as_deref())
        .collect();
    let part = scope.part;
    let mut defined = BTreeSet::new();
    for (line, item) in &part.provide {
        let right = match &item.kind {
            Kind::Event { right } => Some(right),
            Kind::Operation {} => scope.local.operations.get(&item.id).map(|op| &op.right),
            Kind::Fact {} => scope.local.facts.get(&item.id).map(|fact| &fact.right),
            _ => None,
        };
        let Some(right) = right else { continue };
        if host.contains(right.as_str())
            || scope
                .direct
                .iter()
                .any(|dep| dep.documents.rights.contains(right))
            || !defined.insert(right.clone())
        {
            continue;
        }
        if crate::reserved(right) {
            errors.push(Problem::manifest(
                *line,
                format!("Atoll keeps names like {right} for its own rights. Choose another one"),
            ));
        }
        if let Some(other) = set
            .iter()
            .find(|other| other.documents.rights.contains(right) || within(right, &other.manifest))
        {
            errors.push(Problem::manifest(
                *line,
                format!(
                    "The right {right} belongs to {}. Give this part a right of its own",
                    other.manifest.id
                ),
            ));
        }
    }
    for other in set {
        for right in &other.documents.rights {
            if !defined.contains(right) && within(right, part) {
                errors.push(Problem::manifest(
                    1,
                    format!(
                        "{} defines the right {right}, which lies among the names of this part. Remove that part first",
                        other.manifest.id
                    ),
                ));
            }
        }
    }
    defined
}
