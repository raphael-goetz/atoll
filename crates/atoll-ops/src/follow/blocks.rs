//! The hosted Java build can have a different allocation history from
//! Kraken's optional release artifact. Inspect the active reservations too.

use atoll_pack::compiler::{Allocations, PackManifest};
use serde::Deserialize;

use super::*;

/// Keep the public rollout contract while supplying the pack host to control.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct BeginRollout(domain::BeginRollout);

impl JsonSchema for BeginRollout {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        domain::BeginRollout::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        domain::BeginRollout::json_schema(generator)
    }
}

impl domain::Change for BeginRollout {
    type Output = domain::Group;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<domain::Prepared<Self::Output>, ApiError> {
        self.0
            .preview_with_block_check(tx, store, scope, now, |old, new| {
                let load = |release| -> Result<Allocations, ApiError> {
                    let unavailable = || {
                        ApiError::new(
                            ErrorCode::Unavailable,
                            "The server's verified block assignments are unavailable",
                        )
                    };
                    let build = items(tx, self.0.network_id, release)?.ok_or_else(unavailable)?;
                    let bytes = store
                        .blobs()
                        .clone()
                        .with_verify_on_read(true)
                        .get(build.manifest)
                        .map_err(|_| unavailable())?;
                    let manifest: PackManifest =
                        serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
                    Ok(manifest.allocations)
                };
                Ok(same_blocks(&load(old)?, &load(new)?))
            })
    }
}

fn same_blocks(old: &Allocations, next: &Allocations) -> bool {
    old.target == next.target
        && old.world == next.world
        && old.blocks.assignments.iter().filter(|a| !a.retired).eq(next
            .blocks
            .assignments
            .iter()
            .filter(|a| !a.retired))
}

#[cfg(test)]
mod tests {
    use atoll_content::{AllocationManifest, CarrierAssignment, CarrierFamily, Key};

    use super::*;

    #[test]
    fn the_pack_check_does_not_change_the_rollout_input_schema() {
        assert_eq!(
            schemars::schema_for!(BeginRollout),
            schemars::schema_for!(domain::BeginRollout)
        );
    }

    #[test]
    fn a_different_build_order_can_move_an_unchanged_block_to_another_state() {
        let id = ContentId::generate();
        let state = |id, slot, retired| CarrierAssignment {
            id,
            slot,
            retired,
            family: CarrierFamily::NoteBlock,
            when: BTreeMap::new(),
        };
        let built = |assignments| Allocations {
            target: JAVA,
            world: Key::overworld(),
            pools: None,
            blocks: AllocationManifest { assignments },
            item_models: BTreeMap::new(),
            part_models: BTreeMap::new(),
            glyphs: BTreeMap::new(),
        };
        let current = built(vec![state(id, 1, false)]);
        let preceding = state(ContentId::generate(), 0, true);
        let matching = built(vec![preceding.clone(), state(id, 1, false)]);
        assert!(same_blocks(&current, &matching));
        let moved = built(vec![preceding, state(id, 2, false)]);
        assert!(!same_blocks(&current, &moved));
        assert!(!same_blocks(&moved, &current));
    }
}
