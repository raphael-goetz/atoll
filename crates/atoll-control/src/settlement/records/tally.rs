//! How many entries of one player are in a certain state, for a part that
//! limits how much somebody has under way.

use atoll_part::KeyKind;
use atoll_store::{Error, ReadTransaction, Result};
use atoll_types::players::PlayerRef;
use serde_json::{Value, json};

use super::{State, enrolments, invalid};

/// The number of a player's entries for which a field of their record has one
/// value. What belongs to an earlier day or week no longer counts.
#[derive(Clone, Debug)]
pub struct Tally {
    state: State,
    player: PlayerRef,
    field: String,
    equals: Value,
    /// Entries for which it holds.
    pub count: u64,
}

impl Tally {
    /// Refuse to go on if a record began, ended or changed in between so
    /// that another number would come out.
    pub fn recheck(&self, tx: &impl ReadTransaction) -> Result<()> {
        let now = self
            .state
            .tally(tx, self.player, &self.field, &self.equals)?;
        if now.count == self.count {
            return Ok(());
        }
        Err(Error::Conflict {
            expected: self.count,
            actual: now.count,
        })
    }

    /// What a plan depends on.
    pub fn observed(&self) -> (&str, &str, u64) {
        (self.state.id(), &self.field, self.count)
    }
}

impl State {
    /// Count over a state whose key is one player and one entry. The number
    /// of entries per player is bounded when they are taken up.
    pub fn tally(
        &self,
        tx: &impl ReadTransaction,
        player: PlayerRef,
        field: &str,
        equals: &Value,
    ) -> Result<Tally> {
        let column = |kind| self.columns.iter().find(|column| column.kind == kind);
        let (Some(owner), Some(entry), 2) = (
            column(KeyKind::Player),
            column(KeyKind::Entry),
            self.columns.len(),
        ) else {
            return Err(invalid("Count only records about one player and one entry"));
        };
        let mut count = 0;
        for pins in enrolments(tx, self.group.0, player)? {
            if entry.definition.as_ref() != Some(&pins.family) {
                continue;
            }
            let key = json!({&owner.name: player, &entry.name: pins.root.id});
            let row = self.get(tx, &key)?;
            let value = row.value.as_ref().and_then(|value| value.pointer(field));
            count += u64::from(value == Some(equals));
        }
        Ok(Tally {
            state: self.clone(),
            player,
            field: field.to_owned(),
            equals: equals.clone(),
            count,
        })
    }
}
