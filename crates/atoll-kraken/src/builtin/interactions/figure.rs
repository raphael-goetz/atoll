//! Figures that a server shows at authored places: NPCs and holograms.

use std::{borrow::Cow, collections::BTreeSet};

use atoll_content::{
    Key, SoundPlacement,
    rich_text::{Kind, Value, Values},
};
use atoll_types::ContentId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::{Action, ActionCatalog, Check, LABEL, Limits, LocalePolicy, Localized, Npc};
use crate::{
    Dependency,
    builtin::{Problem, Types, locale::CompiledText, validation::Targets},
};

/// Text display with an optional click action.
pub const HOLOGRAM: &str = "atoll.hologram";
/// A hologram's count of players at its pinned route.
pub const DESTINATION_ONLINE: &str = "destination_online";
/// Most places of one NPC or hologram.
pub const MAX_PLACEMENTS: usize = 16;
/// Most NPCs and holograms together on one map or server template, counted
/// over a whole release.
pub const MAX_FIGURES_PER_PLACE: usize = 128;
/// Most places of all NPCs and holograms of a release. A game server shows
/// no more than this.
pub const MAX_FIGURES: usize = 1024;
/// Most lines of one hologram.
pub const MAX_HOLOGRAM_LINES: usize = 16;
/// Most bytes of the text of one figure for one viewer, as an encoded text
/// component over all lines. The 128 figures of one place are then at most
/// 512 KiB per viewer, far below the 64 MiB at which the engine closes a
/// connection. Markup without visible width counts here and nowhere else.
pub const MAX_CAPTION_BYTES: usize = 4096;
/// Most dialogue nodes from the opening to an end, for a placed NPC.
pub const MAX_DIALOGUE_DEPTH: usize = 16;

const WORLD_LIMIT: f64 = 30_000_000.0;
const LINE: Limits = Limits::new(1, 256, 2048);

/// One spot in the world where a figure stands.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// Map or server template that the coordinates belong to, as for a
    /// placed sound.
    pub place: SoundPlacement,
    /// Dimension such as `minecraft:the_nether`. Absent for the default world
    /// of a server and for the world of a match.
    pub world: Option<Key>,
    /// Absolute world coordinates in blocks. An NPC stands on this point. A
    /// hologram has the middle of its lowest line there.
    pub position: [f64; 3],
    /// Facing in degrees: 0 south, 90 west, 180 north, -90 east.
    #[serde(default)]
    #[schemars(range(min = -180, max = 180))]
    pub yaw: f32,
}

fn default_view_range() -> u16 {
    48
}

pub(super) fn npc_view_range() -> u16 {
    default_view_range()
}

fn default_line_width() -> u16 {
    200
}

fn yes() -> bool {
    true
}

/// Bind `<destination_online:int>` to the group behind a published route.
/// A missing or stale count renders as a dash, never as an empty group.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DestinationCount {
    /// Network settings defining the route.
    pub network: ContentId,
    /// Logical route within those settings, as for a transfer.
    pub route: String,
    /// Replace the last line with this text when nobody is there.
    pub empty: Localized,
}

impl DestinationCount {
    // Apply the same authoring policy and pin checks as a route button.
    fn binding(&self) -> Action {
        Action::Transfer {
            network: self.network,
            route: self.route.clone(),
        }
    }
}

/// Localized lines that float at a point.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Hologram {
    /// Fallback policy shared by all lines.
    pub locales: LocalePolicy,
    /// Lines from top to bottom, each shown in the viewer's language.
    #[schemars(length(min = 1, max = 16))]
    pub lines: Vec<Localized>,
    /// Show the number of players at a destination of this release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<DestinationCount>,
    /// Pixels after which the client wraps a line.
    #[serde(default = "default_line_width")]
    #[schemars(range(min = 16, max = 1024))]
    pub line_width: u16,
    /// Distance in blocks up to which a player sees it.
    #[serde(default = "default_view_range")]
    #[schemars(range(min = 4, max = 128))]
    pub view_range: u16,
    /// Hidden until a game shows it in its match.
    #[serde(default)]
    pub hidden: bool,
    /// Turn to each viewer. Otherwise it keeps the facing of its place.
    #[serde(default = "yes")]
    pub follow_viewer: bool,
    /// Optional click binding.
    pub on_click: Option<Action>,
    /// Where it is shown. Without a place it is not shown.
    #[serde(default)]
    #[schemars(length(max = 16))]
    pub placements: Vec<Placement>,
}

pub(super) fn check_view(view_range: u16) -> Result<(), Problem> {
    if !(4..=128).contains(&view_range) {
        return Err(Problem::new(
            "/view_range",
            "show it within 4 to 128 blocks",
        ));
    }
    Ok(())
}

pub(super) fn check_placements(placements: &[Placement]) -> Result<(), Problem> {
    if placements.len() > MAX_PLACEMENTS {
        return Err(Problem::new("/placements", "use at most 16 places"));
    }
    for (i, placement) in placements.iter().enumerate() {
        let path = format!("/placements/{i}");
        if !placement.place.valid() {
            return Err(Problem::new(
                format!("{path}/place/map"),
                "use a map ID or a map name of a match template",
            ));
        }
        if !placement
            .position
            .iter()
            .all(|axis| axis.is_finite() && axis.abs() <= WORLD_LIMIT)
        {
            return Err(Problem::new(
                format!("{path}/position"),
                "stay within 30 million blocks of the origin",
            ));
        }
        if !(-180.0..=180.0).contains(&placement.yaw) {
            return Err(Problem::new(
                format!("{path}/yaw"),
                "use an angle from -180 to 180 degrees",
            ));
        }
    }
    Ok(())
}

/// Count the NPCs and holograms of a snapshot, on each place and in total.
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::builtin) fn check_places(
    targets: &Targets,
) -> Result<(), (atoll_types::ContentId, Problem)> {
    let mut places = std::collections::BTreeMap::<SoundPlacement, usize>::new();
    let mut total = 0;
    for (id, target) in targets {
        if ![super::NPC, HOLOGRAM].contains(&target.schema.as_str()) {
            continue;
        }
        let Some(placements) = target.payload["placements"].as_array() else {
            continue;
        };
        for (i, placement) in placements.iter().enumerate() {
            total += 1;
            if total > MAX_FIGURES {
                return Err((
                    *id,
                    Problem::new(
                        format!("/placements/{i}"),
                        "use at most 1024 places for all NPCs and holograms of a release",
                    ),
                ));
            }
            let Ok(place) = SoundPlacement::deserialize(&placement["place"]) else {
                continue;
            };
            let count = places.entry(place).or_default();
            *count += 1;
            if *count > MAX_FIGURES_PER_PLACE {
                return Err((
                    *id,
                    Problem::new(
                        format!("/placements/{i}/place"),
                        "show at most 128 NPCs and holograms on one map or template",
                    ),
                ));
            }
        }
    }
    Ok(())
}

impl Hologram {
    fn bindings<'a>(&self, viewer: &'a Types) -> Cow<'a, Types> {
        let mut types = Cow::Borrowed(viewer);
        if self.destination.is_some() {
            types.to_mut().insert(DESTINATION_ONLINE.into(), Kind::Int);
        }
        types
    }

    pub(in crate::builtin) fn validate(
        &self,
        actions: &ActionCatalog,
        viewer: &Types,
        allows: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Dependency>, Problem> {
        self.locales.validate()?;
        let types = self.bindings(viewer);
        let mut check = Check {
            locales: &self.locales,
            actions,
            viewer: &types,
            allows,
            edges: Vec::new(),
        };
        if !(1..=MAX_HOLOGRAM_LINES).contains(&self.lines.len()) {
            return Err(Problem::new("/lines", "provide 1 to 16 lines"));
        }
        for (i, line) in self.lines.iter().enumerate() {
            check.text(line, &format!("/lines/{i}"), LINE)?;
        }
        if let Some(destination) = &self.destination {
            check.action(&destination.binding(), "/destination")?;
            check.text(&destination.empty, "/destination/empty", LINE)?;
        }
        // Checks the size over all lines.
        self.caption(viewer)?;
        if !(16..=1024).contains(&self.line_width) {
            return Err(Problem::new("/line_width", "wrap at 16 to 1024 pixels"));
        }
        check_view(self.view_range)?;
        check_placements(&self.placements)?;
        if let Some(action) = &self.on_click {
            check.action(action, "/on_click")?;
        }
        Ok(check.edges)
    }

    pub(in crate::builtin) fn check_resolved(&self, targets: &Targets) -> Result<(), Problem> {
        if let Some(destination) = &self.destination {
            destination
                .binding()
                .check_resolved(targets, "/destination")?;
        }
        match &self.on_click {
            Some(action) => action.check_resolved(targets, "/on_click"),
            None => Ok(()),
        }
    }

    /// Parse all lines once for repeated reads.
    pub fn caption(&self, types: &Types) -> Result<Caption, Problem> {
        Caption::new(
            &self.locales,
            &self.lines,
            &self.bindings(types),
            "/lines",
            LINE,
            self.destination.as_ref().map(|d| &d.empty),
        )
    }
}

impl Npc {
    /// Parse the nameplate once for repeated reads.
    pub fn caption(&self, types: &Types) -> Result<Caption, Problem> {
        let name = std::slice::from_ref(&self.name);
        Caption::new(&self.locales, name, types, "/name", LABEL, None)
    }

    /// Render one dialogue node in the viewer's locale: the speech and the
    /// label of every reply.
    pub fn render_node(
        &self,
        node: usize,
        locale: &str,
        values: &Values,
    ) -> Result<RenderedNode, Problem> {
        let source = self
            .dialogue
            .get(node)
            .ok_or_else(|| Problem::new("/dialogue", "no such dialogue node"))?;
        let types: Types = values
            .iter()
            .map(|(name, value)| (name.clone(), value.kind()))
            .collect();
        let text = |field: &Localized, path: String, limits: Limits| {
            field
                .compile(&self.locales, &types, &path, limits)?
                .render(&self.locales, locale, values)
                .map(|rendered| rendered.component)
        };
        let path = format!("/dialogue/{node}");
        Ok(RenderedNode {
            title: text(&self.name, "/name".into(), LABEL)?,
            text: text(&source.text, format!("{path}/text"), Limits::MESSAGE)?,
            choices: source
                .choices
                .iter()
                .enumerate()
                .map(|(i, choice)| text(&choice.label, format!("{path}/choices/{i}/label"), LABEL))
                .collect::<Result<_, _>>()?,
        })
    }

    /// Index of the node that a reply leads to.
    pub fn next(&self, node: usize, choice: usize) -> Option<usize> {
        let next = self
            .dialogue
            .get(node)?
            .choices
            .get(choice)?
            .next
            .as_ref()?;
        self.dialogue.iter().position(|node| &node.id == next)
    }
}

/// One dialogue node for one viewer, as JSON text components.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedNode {
    /// Name of the speaker.
    pub title: Json,
    /// Speech.
    pub text: Json,
    /// Labels of the replies in authored order.
    pub choices: Vec<Json>,
}

/// The parsed text above an NPC or of a hologram.
#[derive(Clone, Debug)]
pub struct Caption {
    locales: LocalePolicy,
    lines: Vec<CompiledText>,
    empty: Option<CompiledText>,
    uses: BTreeSet<String>,
    pixels: Vec<usize>,
    path: String,
}

fn check_size(bytes: usize, path: &str) -> Result<(), Problem> {
    if bytes > MAX_CAPTION_BYTES {
        return Err(Problem::new(
            path,
            "reduce the formatting to 4 KiB for the whole text",
        ));
    }
    Ok(())
}

/// One text component of all lines.
fn join(lines: impl IntoIterator<Item = Json>) -> Json {
    let mut parts = Vec::new();
    for (i, line) in lines.into_iter().enumerate() {
        if i > 0 {
            parts.push(json!({"text": "\n"}));
        }
        parts.push(line);
    }
    json!({"text": "", "extra": parts})
}

impl Caption {
    fn new(
        locales: &LocalePolicy,
        lines: &[Localized],
        types: &Types,
        path: &str,
        limits: Limits,
        empty: Option<&Localized>,
    ) -> Result<Self, Problem> {
        let lines: Vec<_> = lines
            .iter()
            .map(|line| line.compile(locales, types, path, limits))
            .collect::<Result<_, _>>()?;
        let sample: Values = types
            .iter()
            .map(|(name, kind)| (name.clone(), Value::Unknown(*kind)))
            .collect();
        let mut pixels: Vec<_> = lines.iter().map(|line| line.pixels(&sample)).collect();
        // Each line in its longest translation, because a viewer can get
        // another language for each line.
        let longest = lines.iter().map(|line| line.longest(&sample));
        check_size(join(longest).to_string().len(), path)?;
        let empty = empty
            .map(|line| line.compile(locales, types, "/destination/empty", limits))
            .transpose()?;
        let mut uses: BTreeSet<_> = lines
            .iter()
            .chain(&empty)
            .flat_map(CompiledText::placeholders)
            .map(str::to_owned)
            .collect();
        if let Some(alternate) = &empty {
            let Some((last, heading)) = pixels.split_last_mut() else {
                return Err(Problem::new(path, "provide a line to replace"));
            };
            *last = (*last).max(alternate.pixels(&sample));
            let longest = lines[..heading.len()]
                .iter()
                .chain([alternate])
                .map(|line| line.longest(&sample));
            check_size(join(longest).to_string().len(), "/destination/empty")?;
            uses.insert(DESTINATION_ONLINE.into());
        }
        Ok(Self {
            locales: locales.clone(),
            lines,
            empty,
            uses,
            pixels,
            path: path.to_owned(),
        })
    }

    /// Estimated pixels of the widest line and the number of lines after
    /// wrapping at `line_width`, over all languages.
    pub fn extent(&self, line_width: u16) -> (usize, usize) {
        let limit = usize::from(line_width).max(1);
        let widest = self.pixels.iter().copied().max().unwrap_or_default();
        let lines = self.pixels.iter().map(|px| px.div_ceil(limit).max(1)).sum();
        (widest.min(limit), lines)
    }

    /// Names of the bindings whose values can change the text.
    pub fn uses(&self) -> &BTreeSet<String> {
        &self.uses
    }

    /// Render for one viewer as a single JSON text component of at most
    /// [`MAX_CAPTION_BYTES`].
    pub fn render(&self, locale: &str, values: &Values) -> Result<Json, Problem> {
        let empty = self
            .empty
            .as_ref()
            .filter(|_| matches!(values.get(DESTINATION_ONLINE), Some(Value::Int(0))));
        let lines: Vec<_> = self
            .lines
            .iter()
            .take(self.lines.len() - usize::from(empty.is_some()))
            .chain(empty)
            .map(|line| Ok(line.render(&self.locales, locale, values)?.component))
            .collect::<Result<_, Problem>>()?;
        let text = join(lines);
        check_size(text.to_string().len(), &self.path)?;
        Ok(text)
    }
}
