use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_store::{ReadTransaction, Result};
use atoll_types::{ContentId, NetworkId};

use crate::{
    RevisionMetadata, RevisionRef,
    schema::{ReferenceProblems, field_error},
    storage,
};

/// Fill only unpinned references from the same authoring snapshot. Inherited
/// and explicitly selected versions take precedence over newer authoring heads.
pub(crate) fn resolve(
    tx: &impl ReadTransaction,
    network: NetworkId,
    pins: BTreeMap<ContentId, RevisionRef>,
    removed: &BTreeSet<ContentId>,
    overlay: &BTreeMap<ContentId, RevisionMetadata>,
) -> Result<BTreeMap<ContentId, RevisionMetadata>> {
    let mut pending = Vec::with_capacity(pins.len());
    let mut known = HashSet::with_capacity(pins.len());
    for (id, pin) in pins {
        let invalid = || field_error(id, "/revision", "select an existing live revision");
        if id != pin.id || removed.contains(&id) {
            return Err(invalid().into());
        }
        // A provisional revision number is local to one draft. Never read a
        // different draft's payload or substitute an already committed save.
        let row = match overlay.get(&id) {
            Some(row) => (row.reference() == pin).then(|| row.clone()),
            None => storage::lookup(tx, network, id, Some(pin.revision))?,
        }
        .filter(|row| !row.tombstone)
        .ok_or_else(invalid)?;
        known.insert(id);
        pending.push(row);
    }

    let mut graph = BTreeMap::new();
    while let Some(row) = pending.pop() {
        for edge in &row.dependencies {
            // Leave a missing target out. Once all pins are known the same
            // check can name every occurrence, even a repeated reference.
            if known.insert(edge.id)
                && !removed.contains(&edge.id)
                && let Some(target) =
                    storage::lookup(tx, network, edge.id, None)?.filter(|target| !target.tombstone)
            {
                pending.push(target);
            }
        }
        graph.insert(row.id, row);
    }
    validate_graph(&graph)?;
    Ok(graph)
}

// Independently valid saves from different points in time can form a cycle.
// Keep the DFS stack on the heap and report the edge closing the cycle.
pub(crate) fn validate_graph<P>(
    graph: &BTreeMap<ContentId, crate::ContentRevision<P>>,
) -> Result<()> {
    let mut issues = ReferenceProblems::default();
    for row in graph.values() {
        for edge in &row.dependencies {
            if graph
                .get(&edge.id)
                .is_none_or(|target| target.tombstone || target.schema != edge.schema)
            {
                issues.add(
                    row.id,
                    &edge.path,
                    &format!("in {} needs a live entry of type {}", row.key, edge.schema),
                );
            }
        }
    }
    issues.finish()?;
    let mut keys = HashSet::with_capacity(graph.len());
    let mut complete = HashSet::new();
    let mut visiting = HashSet::new();
    for root in graph.values() {
        if !keys.insert(&root.key) {
            return Err(field_error(root.id, "/key", "select distinct release keys").into());
        }
        if complete.contains(&root.id) {
            continue;
        }
        visiting.insert(root.id);
        let mut stack = vec![(root.id, root.dependencies.iter())];
        while let Some((id, children)) = stack.last_mut() {
            let Some(edge) = children.next() else {
                visiting.remove(id);
                complete.insert(*id);
                stack.pop();
                continue;
            };
            if complete.contains(&edge.id) {
                continue;
            }
            if !visiting.insert(edge.id) {
                return Err(
                    field_error(*id, &edge.path, "remove the cyclic content reference").into(),
                );
            }
            let target = &graph[&edge.id];
            stack.push((edge.id, target.dependencies.iter()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use atoll_store::{Storage, Store};
    use atoll_types::ErrorCode;
    use serde_json::json;

    use super::*;
    use crate::{Kraken, Schema};

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    fn menus(dir: &tempfile::TempDir) -> std::result::Result<Kraken, Box<dyn std::error::Error>> {
        let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
        let mut menu = Schema::new("menu", 1, json!({"type": "object"}));
        menu.references.insert("/links".into(), "menu".into());
        cms.register_schema(menu)?;
        Ok(cms)
    }

    fn resolve_pins(
        cms: &Kraken,
        pins: &[RevisionRef],
        removed: &[ContentId],
    ) -> crate::Result<BTreeMap<ContentId, RevisionMetadata>> {
        let pins = pins.iter().map(|pin| (pin.id, *pin)).collect();
        let removed = removed.iter().copied().collect();
        Ok(cms
            .store
            .read(|tx| resolve(tx, cms.network, pins, &removed, &BTreeMap::new()))?)
    }

    #[test]
    fn closes_transitive_dependencies_and_respects_pins_and_removals() -> TestResult {
        let dir = tempfile::tempdir()?;
        let cms = menus(&dir)?;
        let leaf = cms.create("hub:leaf".parse()?, "menu", 1, json!({}))?;
        let links = json!({"links":[leaf.id, leaf.id]});
        let branch = cms.create("hub:branch".parse()?, "menu", 1, links)?;
        let root = cms.create("hub:root".parse()?, "menu", 1, json!({"links":[branch.id]}))?;
        let head = cms.update(leaf.id, 1, 1, json!({"label":"new"}))?;
        let mut graph = resolve_pins(&cms, &[root.reference()], &[])?;
        assert_eq!(graph.len(), 3);
        assert_eq!(graph[&leaf.id].reference(), head.reference());
        // Even a repeated edge to an already visited target must match its type.
        graph.get_mut(&branch.id).unwrap().dependencies[1].schema = "item".into();
        let error = atoll_types::ApiError::from(validate_graph(&graph).unwrap_err());
        assert_eq!(
            error.details,
            json!({"id":branch.id,"path":"/links/1","keyword":"reference"})
        );

        let error = resolve_pins(&cms, &[root.reference()], &[leaf.id]).unwrap_err();
        assert_eq!(
            error.details["field_paths"],
            json!(["/links/0", "/links/1"])
        );

        let blocked = cms.delete(leaf.id, 2).unwrap_err();
        assert_eq!(blocked.code, ErrorCode::Conflict);
        cms.update(branch.id, 1, 1, json!({}))?;
        let tombstone = cms.delete(leaf.id, 2)?;
        let error = resolve_pins(&cms, &[root.reference(), branch.reference()], &[]).unwrap_err();
        assert_eq!(
            error.details["field_paths"],
            json!(["/links/0", "/links/1"])
        );
        assert!(resolve_pins(&cms, &[tombstone.reference()], &[]).is_err());
        let pinned = resolve_pins(
            &cms,
            &[root.reference(), branch.reference(), leaf.reference()],
            &[],
        )?;
        assert_eq!(pinned[&leaf.id].reference(), leaf.reference());
        Ok(())
    }

    #[test]
    fn mixed_historical_revisions_cannot_close_a_cycle() -> TestResult {
        let dir = tempfile::tempdir()?;
        let cms = menus(&dir)?;
        let a = cms.create("hub:a".parse()?, "menu", 1, json!({}))?;
        let b = cms.create("hub:b".parse()?, "menu", 1, json!({"links":[a.id]}))?;
        cms.update(b.id, 1, 1, json!({}))?;
        let a = cms.update(a.id, 1, 1, json!({"links":[b.id]}))?;
        let error = resolve_pins(&cms, &[a.reference(), b.reference()], &[]).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], "/links/0");
        Ok(())
    }

    #[test]
    fn rejects_foreign_and_overlapping_historical_keys() -> TestResult {
        let dir = tempfile::tempdir()?;
        let cms = menus(&dir)?;
        let old = cms.create("hub:old".parse()?, "menu", 1, json!({}))?;
        cms.rename(old.id, 1, "hub:new".parse()?)?;
        let new = cms.create(old.key.clone(), "menu", 1, json!({}))?;
        let error = resolve_pins(&cms, &[old.reference(), new.reference()], &[]).unwrap_err();
        assert_eq!(error.details["path"], "/key");
        let other = Kraken::new(cms.store.clone(), NetworkId::generate());
        let error = resolve_pins(&other, &[old.reference()], &[]).unwrap_err();
        assert_eq!(error.details["path"], "/revision");
        Ok(())
    }
}
