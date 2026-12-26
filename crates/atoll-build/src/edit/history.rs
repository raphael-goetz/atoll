//! Taking edits back. Undo and redo treat the world as somebody else's: they
//! write only where it still holds what the edit left. Rollback compares too,
//! which makes it safe to repeat.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Change, Changes, DisplayChange, EditError, Pos, Selection, View, same_display};

/// Something an edit or its inverse leaves as it is, because it no longer looks
/// the way it should or cannot be written.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Conflict {
    /// Another block, or the same with other contents.
    Block(Pos),
    /// A display that was removed, moved or changed, that carries or rides
    /// something, or that the engine refused.
    Display(Uuid),
}

/// Changes that take an edit back, and what they leave out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inverse {
    /// What to write, against the world as it is now.
    pub changes: Changes,
    /// Positions and displays left alone, in the order of the edit.
    pub conflicts: Vec<Conflict>,
}

/// Swap old and new.
pub fn invert(changes: Changes) -> Changes {
    Changes {
        blocks: changes
            .blocks
            .into_iter()
            .map(|Change { pos, old, new }| Change {
                pos,
                old: new,
                new: old,
            })
            .collect(),
        displays: changes
            .displays
            .into_iter()
            .map(DisplayChange::inverse)
            .collect(),
    }
}

/// Restore what an edit replaced. `skipped` is what the edit itself
/// could not write; they are nobody's conflict and stay out of both lists.
pub fn undo(
    view: &dyn View,
    edit: Changes,
    skipped: &HashSet<Conflict>,
) -> Result<Inverse, EditError> {
    redo(view, invert(edit), skipped)
}

/// Write what an undone edit had written: the mirror image of [`undo`].
pub fn redo(
    view: &dyn View,
    edit: Changes,
    skipped: &HashSet<Conflict>,
) -> Result<Inverse, EditError> {
    let mut inverse = Inverse::default();
    for change in edit.blocks {
        if skipped.contains(&Conflict::Block(change.pos)) {
            continue;
        }
        let now = view.cell(change.pos).ok_or(EditError::Unloaded)?;
        if view.same(&now, &change.old) {
            inverse.changes.blocks.push(change);
        } else {
            inverse.conflicts.push(Conflict::Block(change.pos));
        }
    }
    for change in edit.displays {
        let id = change.display().id;
        if skipped.contains(&Conflict::Display(id)) {
            continue;
        }
        let present = present(view, change.display())?;
        let expected = match &change {
            DisplayChange::Added(_) => present.is_none(),
            DisplayChange::Removed(display) => {
                present.is_some_and(|now| !now.stacked && same_display(&now, display))
            }
        };
        if expected {
            inverse.changes.displays.push(change);
        } else {
            inverse.conflicts.push(Conflict::Display(id));
        }
    }
    Ok(inverse)
}

/// Reverse completed writes of an interrupted edit. Preserve intervening
/// changes, including changes to container inventories.
pub fn rollback(view: &dyn View, edit: Changes) -> Result<Inverse, EditError> {
    let mut inverse = Inverse::default();
    for Change { pos, old, new } in edit.blocks {
        let now = view.cell(pos).ok_or(EditError::Unloaded)?;
        if view.same(&now, &old) {
            continue;
        }
        if view.same(&now, &new) {
            inverse.changes.blocks.push(Change {
                pos,
                old: now,
                new: old,
            });
        } else {
            inverse.conflicts.push(Conflict::Block(pos));
        }
    }
    for change in edit.displays {
        let present = present(view, change.display())?;
        match (change, present) {
            (DisplayChange::Added(added), Some(now))
                if now.stacked || !same_display(&now, &added) =>
            {
                inverse.conflicts.push(Conflict::Display(added.id));
            }
            (DisplayChange::Added(_), Some(now)) => {
                inverse.changes.displays.push(DisplayChange::Removed(now));
            }
            (DisplayChange::Removed(before), None) => {
                inverse.changes.displays.push(DisplayChange::Added(before));
            }
            (DisplayChange::Added(_), None) | (DisplayChange::Removed(_), Some(_)) => {}
        }
    }
    Ok(inverse)
}

/// Find a display by its UUID in the block it is recorded in. One that moved
/// to another block counts as gone.
fn present(view: &dyn View, display: &super::Display) -> Result<Option<super::Display>, EditError> {
    let block = display.position.map(|n| n.floor() as i32);
    view.cell(block).ok_or(EditError::Unloaded)?;
    Ok(view
        .displays(&Selection::new(block, block))
        .into_iter()
        .find(|present| present.id == display.id))
}
