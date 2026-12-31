//! Authored menu and NPC interactions. Resolution only visits the pinned graph.

mod action;
mod figure;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{
    AssetRef, Font, Glyph, GlyphRef,
    rich_text::{Node, Part, Style, Template},
};
use atoll_types::ContentId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    FONT, ITEM, Limits, LocalePolicy, Localized, Problem, Types,
    validation::{Targets, decode, name},
};
use crate::Dependency;
pub use action::*;
#[cfg(not(target_arch = "wasm32"))]
pub(super) use figure::check_places;
pub use figure::{
    Caption, DESTINATION_ONLINE, DestinationCount, HOLOGRAM, Hologram, MAX_CAPTION_BYTES,
    MAX_DIALOGUE_DEPTH, MAX_FIGURES, MAX_FIGURES_PER_PLACE, MAX_HOLOGRAM_LINES, MAX_PLACEMENTS,
    Placement, RenderedNode,
};

/// Paginated inventory menu.
pub const MENU: &str = "atoll.menu";
/// Non-player character with localized dialogue.
pub const NPC: &str = "atoll.npc";

/// A viewer can navigate the pages in authored order.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Menu {
    /// Fallback policy shared by all pages.
    pub locales: LocalePolicy,
    /// The first page opens by default. A menu that shows a list has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 16))]
    pub pages: Vec<MenuPage>,
    /// List of an installed part that this menu shows in place of pages,
    /// such as trail.quest_list. Its rows are those of the viewer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 3, max = 96))]
    pub list: Option<String>,
    /// Custom items that open this menu when a player uses them. An item's
    /// own permission node still decides who may use it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 16), extend("uniqueItems" = true))]
    pub opened_by: Vec<ContentId>,
}

/// A standard nine-column inventory.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MenuPage {
    /// Localized inventory title.
    pub title: Localized,
    /// Number of nine-slot rows.
    #[schemars(range(min = 1, max = 6))]
    pub rows: u8,
    /// Named bitmap in a versioned font.
    pub background: Option<GlyphRef>,
    /// Occupied cells in this page.
    #[schemars(length(min = 1, max = 54))]
    pub slots: Vec<MenuSlot>,
}

/// One displayed stack. A slot without an action is decorative.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MenuSlot {
    /// Zero-based row-major index.
    #[schemars(range(max = 53))]
    pub index: u8,
    /// Permanent identity of the item icon.
    pub item: ContentId,
    /// Localized text for the icon. The placeholder `rank` shows a dash until
    /// players have ranks, and `queue_position` until players can queue from a
    /// server.
    pub label: Localized,
    /// Optional click binding.
    pub action: Option<Action>,
}

/// One menu page rendered for a viewer, ready for an engine window.
#[derive(Clone, Debug)]
pub struct RenderedPage {
    /// Localized, substituted window title.
    pub title: atoll_content::rich_text::Rendered,
    /// Number of nine-slot rows.
    pub rows: u8,
    /// Background bitmap to draw behind the title, if any.
    pub background: Option<GlyphRef>,
    /// Occupied slots in authored order.
    pub slots: Vec<RenderedSlot>,
}

/// One rendered stack.
#[derive(Clone, Debug)]
pub struct RenderedSlot {
    /// Zero-based row-major index.
    pub index: u8,
    /// Permanent identity of the item icon.
    pub item: ContentId,
    /// Localized, substituted label.
    pub label: atoll_content::rich_text::Rendered,
    /// Binding run for a valid click. Absent for decoration.
    pub action: Option<Action>,
}

impl Menu {
    /// Render one page in the viewer's locale with bound CMS data. The
    /// locale falls back through the menu's policy to the packaged text.
    pub fn render_page(
        &self,
        page: usize,
        locale: &str,
        values: &atoll_content::rich_text::Values,
    ) -> Result<RenderedPage, Problem> {
        let source = self
            .pages
            .get(page)
            .ok_or_else(|| Problem::new("/pages", "no such page"))?;
        let types: Types = values
            .iter()
            .map(|(name, value)| (name.clone(), value.kind()))
            .collect();
        let text = |field: &Localized, path: String| {
            field.compile(&self.locales, &types, &path, LABEL)?.render(
                &self.locales,
                locale,
                values,
            )
        };
        let path = format!("/pages/{page}");
        let mut slots = Vec::with_capacity(source.slots.len());
        for (i, slot) in source.slots.iter().enumerate() {
            slots.push(RenderedSlot {
                index: slot.index,
                item: slot.item,
                label: text(&slot.label, format!("{path}/slots/{i}/label"))?,
                action: slot.action.clone(),
            });
        }
        Ok(RenderedPage {
            title: text(&source.title, format!("{path}/title"))?,
            rows: source.rows,
            background: source.background.clone(),
            slots,
        })
    }
}

/// A character that stands at authored places and talks.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Npc {
    /// Fallback policy shared by the nameplate and all dialogue.
    pub locales: LocalePolicy,
    /// Localized nameplate.
    pub name: Localized,
    /// Namespaced PNG path and expected digest of a 64 by 64 pixel skin. It
    /// ships in the pack of the release. Without one, and for a player without
    /// the pack, the NPC has a default look.
    pub skin: Option<AssetRef>,
    /// The skin has slim arms.
    #[serde(default)]
    pub slim: bool,
    /// Turn towards each nearby viewer. Otherwise keep the placed facing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_viewer: bool,
    /// Distance in blocks up to which a player sees the NPC.
    #[serde(default = "figure::npc_view_range")]
    #[schemars(range(min = 4, max = 128))]
    pub view_range: u16,
    /// Where the NPC stands. Without a place it is not shown.
    #[serde(default)]
    #[schemars(length(max = 16))]
    pub placements: Vec<Placement>,
    /// Hidden until a game shows it in its match.
    #[serde(default)]
    pub hidden: bool,
    /// Optional binding on direct interaction. The dialogue opens on a click
    /// only without one.
    pub on_click: Option<Action>,
    /// Dialogue tree, starting at the first node.
    #[schemars(length(min = 1, max = 64))]
    pub dialogue: Vec<DialogueNode>,
}

/// One turn in a conversation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DialogueNode {
    /// Unique name local to the dialogue tree.
    pub id: String,
    /// Localized speech.
    pub text: Localized,
    /// A node with no choices ends the conversation.
    #[serde(default)]
    #[schemars(length(max = 8))]
    pub choices: Vec<DialogueChoice>,
}

/// A reply either continues the dialogue or invokes one terminal action.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DialogueChoice {
    /// Reply shown to the viewer.
    pub label: Localized,
    /// ID of a child node, mutually exclusive with an action.
    pub next: Option<String>,
    /// Binding for a reply that finishes this branch.
    pub action: Option<Action>,
}

const LABEL: Limits = Limits::new(1, 64, 270);

// Ordinary rich text can suggest commands. Interaction surfaces instead
// require every click to be an explicit, capability-checked action.
fn has_click(nodes: &[Node]) -> bool {
    nodes.iter().any(|node| match &node.part {
        Part::Span(Style::Click(_), _) => true,
        Part::Span(_, children) => has_click(children),
        _ => false,
    })
}

struct Check<'a> {
    locales: &'a LocalePolicy,
    viewer: &'a Types,
    actions: &'a ActionCatalog,
    allows: &'a dyn Fn(&str) -> bool,
    edges: Vec<Dependency>,
}

impl Check<'_> {
    fn text(&self, field: &Localized, path: &str, limits: Limits) -> Result<(), Problem> {
        field.compile(self.locales, self.viewer, path, limits)?;
        let check = |markup: &str, source: String| {
            if markup.trim().is_empty() {
                return Err(Problem::new(source, "supply nonblank text"));
            }
            if markup.contains("<click:")
                && has_click(
                    Template::parse(markup)
                        .map_err(|e| Problem::markup(&source, e))?
                        .nodes(),
                )
            {
                return Err(Problem::new(source, "use a typed action for interactions"));
            }
            Ok(())
        };
        check(&field.packaged, format!("{path}/packaged"))?;
        for (locale, markup) in &field.translations {
            check(markup, format!("{path}/translations/{locale}"))?;
        }
        Ok(())
    }

    fn action(&mut self, action: &Action, path: &str) -> Result<(), Problem> {
        self.edges
            .extend(self.actions.check(action, path, self.allows)?);
        Ok(())
    }
}

impl Menu {
    pub(super) fn validate(
        &self,
        actions: &ActionCatalog,
        viewer: &Types,
        allows: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Dependency>, Problem> {
        self.locales.validate()?;
        match &self.list {
            Some(list) if list.len() > 96 || !list.contains('.') || !list.split('.').all(name) => {
                return Err(Problem::new(
                    "/list",
                    "name a list of an installed part, such as trail.quest_list",
                ));
            }
            Some(_) if !self.pages.is_empty() => {
                return Err(Problem::new(
                    "/pages",
                    "remove the pages or the list, as a menu shows only one of them",
                ));
            }
            None if !(1..=16).contains(&self.pages.len()) => {
                return Err(Problem::new("/pages", "provide 1 to 16 pages"));
            }
            _ => {}
        }
        let mut check = Check {
            locales: &self.locales,
            actions,
            viewer,
            allows,
            edges: Vec::new(),
        };
        if self.opened_by.len() > 16 {
            return Err(Problem::new("/opened_by", "select at most 16 items"));
        }
        let mut openers = BTreeSet::new();
        for (i, item) in self.opened_by.iter().enumerate() {
            let path = format!("/opened_by/{i}");
            if !openers.insert(*item) {
                return Err(Problem::new(path, "select each item once"));
            }
            check.edges.push(Dependency {
                id: *item,
                schema: ITEM.into(),
                path,
            });
        }
        for (i, page) in self.pages.iter().enumerate() {
            let path = format!("/pages/{i}");
            check.text(&page.title, &format!("{path}/title"), LABEL)?;
            if !(1..=6).contains(&page.rows) {
                return Err(Problem::new(format!("{path}/rows"), "provide 1 to 6 rows"));
            }
            if let Some(background) = &page.background {
                if background.glyph.trim().is_empty() || background.glyph.len() > 128 {
                    return Err(Problem::new(
                        format!("{path}/background/glyph"),
                        "use a named bitmap glyph",
                    ));
                }
                check.edges.push(Dependency {
                    id: background.font,
                    schema: FONT.into(),
                    path: format!("{path}/background/font"),
                });
            }
            if !(1..=54).contains(&page.slots.len()) {
                return Err(Problem::new(
                    format!("{path}/slots"),
                    "provide 1 to 54 slots",
                ));
            }
            let mut occupied = BTreeSet::new();
            for (j, slot) in page.slots.iter().enumerate() {
                let path = format!("{path}/slots/{j}");
                if slot.index >= page.rows * 9 || !occupied.insert(slot.index) {
                    return Err(Problem::new(
                        format!("{path}/index"),
                        "select an unused slot on this page",
                    ));
                }
                check.text(&slot.label, &format!("{path}/label"), LABEL)?;
                check.edges.push(Dependency {
                    id: slot.item,
                    schema: ITEM.into(),
                    path: format!("{path}/item"),
                });
                if let Some(action) = &slot.action {
                    if matches!(action, Action::Interact { place: Some(_), .. }) {
                        return Err(Problem::new(
                            format!("{path}/action/place"),
                            "Only a figure can confirm a place",
                        ));
                    }
                    check.action(action, &format!("{path}/action"))?;
                }
            }
        }
        Ok(check.edges)
    }

    pub(super) fn check_resolved(&self, targets: &Targets) -> Result<(), Problem> {
        for (i, page) in self.pages.iter().enumerate() {
            if let Some(background) = &page.background
                && !targets
                    .get(&background.font)
                    .and_then(|entry| decode::<Font>(&entry.payload).ok())
                    .is_some_and(|font| {
                        matches!(
                            font.glyphs.get(&background.glyph),
                            Some(Glyph::Bitmap { .. })
                        )
                    })
            {
                return Err(Problem::new(
                    format!("/pages/{i}/background/glyph"),
                    "select a bitmap from the pinned font",
                ));
            }
            for (j, slot) in page.slots.iter().enumerate() {
                if let Some(action) = &slot.action {
                    action.check_resolved(targets, &format!("/pages/{i}/slots/{j}/action"))?;
                }
            }
        }
        Ok(())
    }
}

impl Npc {
    pub(super) fn validate(
        &self,
        actions: &ActionCatalog,
        viewer: &Types,
        allows: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Dependency>, Problem> {
        self.locales.validate()?;
        let mut check = Check {
            locales: &self.locales,
            actions,
            viewer,
            allows,
            edges: Vec::new(),
        };
        check.text(&self.name, "/name", LABEL)?;
        // Entries of the first two versions had no such limit.
        if !self.placements.is_empty() {
            self.caption(viewer)?;
        }
        if self.skin.as_ref().is_some_and(|skin| {
            !skin.path.path().ends_with(".png") || skin.path.as_str().len() > 256
        }) {
            return Err(Problem::new(
                "/skin/path",
                "use a namespaced PNG path of at most 256 bytes",
            ));
        }
        figure::check_view(self.view_range)?;
        figure::check_placements(&self.placements)?;
        if let Some(action) = &self.on_click {
            check.action(action, "/on_click")?;
        }
        if !(1..=64).contains(&self.dialogue.len()) {
            return Err(Problem::new("/dialogue", "provide 1 to 64 dialogue nodes"));
        }
        let mut ids = BTreeMap::new();
        for (i, node) in self.dialogue.iter().enumerate() {
            if !name(&node.id) || ids.insert(&node.id, i).is_some() {
                return Err(Problem::new(
                    format!("/dialogue/{i}/id"),
                    "supply a unique dialogue node name",
                ));
            }
        }
        // Every node except the opening must have exactly one parent.
        let mut seen = BTreeSet::from([0]);
        let mut pending = vec![(0, 1)];
        while let Some((i, depth)) = pending.pop() {
            let node = &self.dialogue[i];
            let path = format!("/dialogue/{i}");
            check.text(&node.text, &format!("{path}/text"), Limits::MESSAGE)?;
            if node.choices.len() > 8 {
                return Err(Problem::new(
                    format!("{path}/choices"),
                    "offer at most 8 replies",
                ));
            }
            for (j, reply) in node.choices.iter().enumerate() {
                let path = format!("{path}/choices/{j}");
                check.text(&reply.label, &format!("{path}/label"), LABEL)?;
                match (&reply.next, &reply.action) {
                    (Some(next), None) => {
                        let child = ids.get(next).copied().ok_or_else(|| {
                            Problem::new(format!("{path}/next"), "select a dialogue node")
                        })?;
                        // A player can restart the conversation with a fresh
                        // click. The opening is already checked at depth one.
                        if child == 0 && i != 0 {
                            continue;
                        }
                        if !seen.insert(child) {
                            return Err(Problem::new(
                                format!("{path}/next"),
                                "select a child without a parent or cycle",
                            ));
                        }
                        // Entries of the first two versions had no such limit.
                        if depth >= MAX_DIALOGUE_DEPTH && !self.placements.is_empty() {
                            return Err(Problem::new(
                                format!("{path}/next"),
                                "end each branch after at most 16 nodes",
                            ));
                        }
                        pending.push((child, depth + 1));
                    }
                    (None, Some(action)) => check.action(action, &format!("{path}/action"))?,
                    _ => {
                        return Err(Problem::new(
                            format!("{path}/action"),
                            "supply either a next node or one action",
                        ));
                    }
                }
            }
        }
        if let Some(i) = (0..self.dialogue.len()).find(|i| !seen.contains(i)) {
            return Err(Problem::new(
                format!("/dialogue/{i}/id"),
                "link this node from the opening conversation",
            ));
        }
        Ok(check.edges)
    }

    pub(super) fn check_resolved(&self, targets: &Targets) -> Result<(), Problem> {
        if let Some(action) = &self.on_click {
            action.check_resolved(targets, "/on_click")?;
        }
        for (i, node) in self.dialogue.iter().enumerate() {
            for (j, reply) in node.choices.iter().enumerate() {
                if let Some(action) = &reply.action {
                    action.check_resolved(targets, &format!("/dialogue/{i}/choices/{j}/action"))?;
                }
            }
        }
        Ok(())
    }
}
