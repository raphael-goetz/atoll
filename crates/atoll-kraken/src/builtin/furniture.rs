//! Placeable furniture: an item, a shape and what a click does.

use atoll_content::{MAX_FURNITURE_CELLS, MAX_HITBOXES, Severity, valid_permission};
use atoll_types::ContentId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Action, ActionCatalog, ITEM, Problem, validation::Targets};
use crate::Dependency;

/// Furniture that players place with an item.
pub const FURNITURE: &str = "atoll.furniture";
/// Version of the furniture schema. Studio used to register a version 1 by
/// hand that had a shape only, which no server could place.
pub const FURNITURE_VERSION: u32 = 2;

/// An entry from before [`FURNITURE_VERSION`]. A release that holds one can
/// still be published and run, but nobody can place it.
#[derive(Clone, Copy, Debug)]
pub struct ShapeOnlyFurniture;

/// A placeable piece of furniture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Furniture {
    /// Custom item that places this piece and comes back when the piece is
    /// removed. An item places one kind of furniture only.
    pub item: ContentId,
    /// Permission node a player needs to place this piece, such as
    /// `harbor:furniture.bench`. Without it everyone who may build can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<String>,
    /// What happens when a player uses the placed piece.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_use: Option<Action>,
    /// Model, solid boxes, clickable boxes, seats and rotation rule.
    pub shape: atoll_content::Furniture,
}

impl Furniture {
    pub(super) fn validate(
        &self,
        actions: &ActionCatalog,
        allows: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Dependency>, Problem> {
        if self.shape.permission.is_some() {
            return Err(Problem::new(
                "/shape/permission",
                "set the permission beside the shape",
            ));
        }
        if self.shape.item.is_some() {
            return Err(Problem::new(
                "/shape/item",
                "name the item beside the shape, not in it",
            ));
        }
        if let Some(problem) = self
            .shape
            .analyze()
            .1
            .into_iter()
            .find(|d| d.severity == Severity::Error)
        {
            return Err(Problem::new(
                format!("/shape{}", problem.path),
                problem.message,
            ));
        }
        if self.shape.display.scale != 1. {
            return Err(Problem::new(
                "/shape/display/scale",
                "placed furniture keeps the size of its model; use 1 and scale the model",
            ));
        }
        if self
            .permission
            .as_deref()
            .is_some_and(|node| !valid_permission(node))
        {
            return Err(Problem::new(
                "/permission",
                "use a namespace:node permission of at most 128 lowercase characters",
            ));
        }
        if self.shape.collision_boxes.is_empty() && self.shape.interaction_boxes.is_empty() {
            return Err(Problem::new(
                "/shape/interaction_boxes",
                "add a collision or an interaction box, or nobody can remove the piece",
            ));
        }
        let cells = self.shape.most_cells();
        if cells > MAX_FURNITURE_CELLS {
            return Err(Problem::new(
                "/shape/collision_boxes",
                format!("fill at most {MAX_FURNITURE_CELLS} blocks in every direction"),
            ));
        }
        // Every filled block is clickable as well.
        if cells + self.shape.interaction_boxes.len() > MAX_HITBOXES {
            return Err(Problem::new(
                "/shape/interaction_boxes",
                format!("use at most {MAX_HITBOXES} filled blocks and interaction boxes together"),
            ));
        }
        let mut edges = vec![Dependency {
            path: "/item".into(),
            id: self.item,
            schema: ITEM.into(),
        }];
        if let Some(action) = &self.on_use {
            // A piece stands wherever somebody put it.
            if matches!(action, Action::Interact { place: Some(_), .. }) {
                return Err(Problem::new(
                    "/on_use/place",
                    "Only a figure can confirm a place",
                ));
            }
            edges.extend(actions.check(action, "/on_use", allows)?);
        }
        Ok(edges)
    }

    pub(super) fn check_resolved(&self, targets: &Targets) -> Result<(), Problem> {
        match &self.on_use {
            Some(action) => action.check_resolved(targets, "/on_use"),
            None => Ok(()),
        }
    }
}

/// What a person should know before a release with these pieces goes out. The
/// entries are valid, but players could not place something the way it looks.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn furniture_warnings<'a>(
    entries: impl IntoIterator<Item = (&'a crate::RevisionMetadata, serde_json::Value)>,
) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut placed = std::collections::BTreeMap::new();
    for (row, payload) in entries {
        if row.schema == FURNITURE {
            if let Ok(piece) = super::validation::decode::<Furniture>(&payload) {
                pieces.push((&row.key, piece));
            }
        } else if row.schema == super::BLOCK
            && let Ok(item) = serde_json::from_value::<ContentId>(payload["item"].clone())
        {
            placed.insert(item, &row.key);
        }
    }
    let mut warnings = Vec::new();
    for (key, piece) in pieces {
        let below = piece.shape.cells(0.).iter().any(|[_, y, _]| *y < 0);
        if below {
            warnings.push(format!(
                "{key}: a collision box starts below 0 and fills the block that the piece stands on. Players can never place it on top of a block."
            ));
        }
        if let Some(block) = placed.get(&piece.item) {
            warnings.push(format!(
                "{key}: its item also places the block {block}. The item places the furniture, so nobody can place that block."
            ));
        }
    }
    warnings
}

/// One item can place one kind of furniture. With two, the server would have
/// to guess.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn check_items(targets: &Targets) -> Result<(), (ContentId, Problem)> {
    let mut items = std::collections::BTreeSet::new();
    for (id, target) in targets {
        if target.schema == FURNITURE
            && let Ok(piece) = super::validation::decode::<Furniture>(&target.payload)
            && !items.insert(piece.item)
        {
            return Err((
                *id,
                Problem::new("/item", "another furniture is placed with this item"),
            ));
        }
    }
    Ok(())
}
