//! The builder's side of an edit: the commands under `/build`, the selection
//! and the clipboard. Knows neither the engine nor the store.

use std::sync::Arc;

use crate::{
    edit::{Clipboard, Mask, Operation, Pattern, Pos, Selection, Transform},
    syntax,
};

/// Blocks in the affected area above which a builder has to confirm: a cube
/// of 32 blocks.
pub(crate) const CONFIRM_ABOVE: u64 = 32_768;
/// Largest radius of a ball or column.
pub(crate) const MAX_RADIUS: u32 = 16;
/// Largest height of a column.
const MAX_HEIGHT: u32 = 64;
/// How far away the block may be that a ball or column starts at.
pub(crate) const REACH: f64 = 128.0;

pub(crate) const HELP: &str = "\
/build list, open <project> [branch], leave
/build wand: left click sets corner 1, right click corner 2
/build corner <1|2> [x y z], area, grow <n> [direction], shrink <n> [direction], shift <n> [direction]
/build fill <blocks> [only], replace <only> <blocks>, outline <blocks>, hollow [walls] [blocks], clear
/build copy, cut, load <asset>, paste [turn <1-3>] [mirror <x|z>] [noair]
/build ball <radius> <blocks> [only], column <radius> <height> <blocks> [only]
/build item <key>: gives you an item of the map's content, such as one that places furniture
/build confirm, cancel, undo [number], redo [number], history, save";

/// A direction in the world.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Direction {
    pub(crate) axis: usize,
    pub(crate) high: bool,
}

impl Direction {
    fn parse(word: &str) -> Option<Self> {
        let (axis, high) = match word {
            "east" => (0, true),
            "west" => (0, false),
            "up" => (1, true),
            "down" => (1, false),
            "south" => (2, true),
            "north" => (2, false),
            _ => return None,
        };
        Some(Self { axis, high })
    }

    /// Where somebody with this view looks, up and down only if steep.
    pub(crate) fn of_view(yaw: f32, pitch: f32) -> Self {
        if pitch.abs() > 60.0 {
            return Self {
                axis: 1,
                high: pitch < 0.0,
            };
        }
        let quarter = (yaw.rem_euclid(360.0) / 90.0).round() as u32 % 4;
        let (axis, high) = [(2, true), (0, false), (2, false), (0, true)][quarter as usize];
        Self { axis, high }
    }
}

/// One command after `/build`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Command {
    Help,
    List,
    Open {
        project: String,
        branch: String,
    },
    Leave,
    Wand,
    Corner {
        first: bool,
        at: Option<Pos>,
    },
    Area,
    /// Move one side, or with no direction all of them. Negative shrinks.
    Grow {
        by: i32,
        side: Option<Direction>,
    },
    Shift {
        by: i32,
        to: Option<Direction>,
    },
    /// An edit of the selected area.
    Edit {
        operation: Operation,
        mask: Mask,
    },
    Copy {
        cut: bool,
    },
    Load(String),
    Paste {
        transform: Transform,
        air: bool,
    },
    /// A ball, or a column of this height, at the block the builder looks at.
    Shape {
        radius: u32,
        height: Option<u32>,
        pattern: Pattern,
        mask: Mask,
    },
    Confirm,
    Cancel,
    Undo(Option<u64>),
    Redo(Option<u64>),
    History,
    Save,
    /// Get an item of the map's content by its key.
    Item(String),
}

fn number<T: std::str::FromStr>(word: Option<&str>, what: &str) -> Result<T, String> {
    word.and_then(|word| word.parse().ok())
        .ok_or_else(|| format!("{what} must be a whole number"))
}

fn within(n: u32, limit: u32, what: &str) -> Result<u32, String> {
    if (1..=limit).contains(&n) {
        Ok(n)
    } else {
        Err(format!("{what} must be from 1 to {limit}"))
    }
}

fn blocks(word: Option<&str>) -> Result<Pattern, String> {
    let word = word.ok_or("Name the blocks to write, such as stone or 3*stone,dirt")?;
    syntax::pattern(word).map_err(|error| format!("In \"{word}\", {error}"))
}

fn only(word: Option<&str>) -> Result<Mask, String> {
    let Some(word) = word else {
        return Ok(Mask::Any);
    };
    syntax::mask(word).map_err(|error| format!("In \"{word}\", {error}"))
}

fn direction(word: Option<&str>) -> Result<Option<Direction>, String> {
    word.map(|word| {
        Direction::parse(word).ok_or_else(|| {
            format!("\"{word}\" is no direction. Use north, south, east, west, up or down")
        })
    })
    .transpose()
}

impl Command {
    /// Read what follows `/build`. The error is a sentence for the builder.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let mut words = text.split_ascii_whitespace();
        let Some(verb) = words.next() else {
            return Ok(Self::Help);
        };
        let command = match verb {
            "help" => Self::Help,
            "list" => Self::List,
            "leave" => Self::Leave,
            "open" => {
                // A project's name may hold spaces, so it can be quoted.
                let rest = text.trim_start()[verb.len()..].trim();
                let (project, branch) = match rest.strip_prefix('"') {
                    Some(quoted) => quoted
                        .split_once('"')
                        .ok_or("The project's name has no closing quote")?,
                    None => rest.split_once(' ').unwrap_or((rest, "")),
                };
                if project.is_empty() {
                    return Err("Name the project. /build list shows them".into());
                }
                let mut branch = branch.split_ascii_whitespace();
                let open = Self::Open {
                    project: project.into(),
                    branch: branch.next().unwrap_or("main").into(),
                };
                if branch.next().is_some() {
                    return Err("Put a name with spaces into double quotes".into());
                }
                return Ok(open);
            }
            "wand" => Self::Wand,
            "area" => Self::Area,
            "corner" => {
                let first = match words.next() {
                    Some("1") => true,
                    Some("2") => false,
                    _ => return Err("Use /build corner <1|2> [x y z]".into()),
                };
                let at = match words.next() {
                    None => None,
                    x => Some([
                        number(x, "x")?,
                        number(words.next(), "y")?,
                        number(words.next(), "z")?,
                    ]),
                };
                Self::Corner { first, at }
            }
            "grow" | "shrink" => {
                let by = within(number(words.next(), "The number of blocks")?, 1024, "It")? as i32;
                Self::Grow {
                    by: if verb == "grow" { by } else { -by },
                    side: direction(words.next())?,
                }
            }
            "shift" => Self::Shift {
                by: within(number(words.next(), "The number of blocks")?, 4096, "It")? as i32,
                to: direction(words.next())?,
            },
            "fill" => Self::Edit {
                operation: Operation::Fill(blocks(words.next())?),
                mask: only(words.next())?,
            },
            "replace" => {
                let from = words.next().ok_or("Name the blocks to replace")?;
                Self::Edit {
                    operation: Operation::Replace {
                        from: only(Some(from))?,
                        to: blocks(words.next())?,
                    },
                    mask: Mask::Any,
                }
            }
            "outline" => Self::Edit {
                operation: Operation::Outline(blocks(words.next())?),
                mask: Mask::Any,
            },
            "hollow" => {
                let mut next = words.next();
                let walls = match next.and_then(|word| word.parse().ok()) {
                    Some(walls) => {
                        next = words.next();
                        within(walls, 64, "The number of walls")?
                    }
                    None => 1,
                };
                let inside = match next {
                    Some(word) => blocks(Some(word))?,
                    None => Pattern::air(),
                };
                Self::Edit {
                    operation: Operation::Hollow { walls, inside },
                    mask: Mask::Any,
                }
            }
            "clear" => Self::Edit {
                operation: Operation::Clear,
                mask: Mask::Any,
            },
            "copy" => Self::Copy { cut: false },
            "cut" => Self::Copy { cut: true },
            "load" => Self::Load(
                words
                    .next()
                    .ok_or("Name a schematic of the asset library")?
                    .into(),
            ),
            "paste" => {
                let (mut transform, mut air) = (Transform::IDENTITY, true);
                while let Some(word) = words.next() {
                    match word {
                        "noair" => air = false,
                        "turn" => {
                            let turns = number(words.next(), "The number of quarter turns")?;
                            transform = transform.turned(within(turns, 3, "It")? as i32);
                        }
                        "mirror" => {
                            transform = match words.next() {
                                Some("x") => transform.mirrored_x(),
                                Some("z") => transform.mirrored_z(),
                                _ => return Err("Use mirror x or mirror z".into()),
                            }
                        }
                        _ => {
                            return Err(
                                "Use /build paste [turn <1-3>] [mirror <x|z>] [noair]".into()
                            );
                        }
                    }
                }
                Self::Paste { transform, air }
            }
            "ball" | "column" => {
                let radius = number(words.next(), "The radius")?;
                let radius = within(radius, MAX_RADIUS, "The radius")?;
                let height = if verb == "column" {
                    let height = number(words.next(), "The height")?;
                    Some(within(height, MAX_HEIGHT, "The height")?)
                } else {
                    None
                };
                Self::Shape {
                    radius,
                    height,
                    pattern: blocks(words.next())?,
                    mask: only(words.next())?,
                }
            }
            "confirm" => Self::Confirm,
            "cancel" => Self::Cancel,
            "undo" | "redo" => {
                let edit = match words.next() {
                    None => None,
                    word => Some(number(word, "The edit")?),
                };
                if verb == "undo" {
                    Self::Undo(edit)
                } else {
                    Self::Redo(edit)
                }
            }
            "history" => Self::History,
            "save" => Self::Save,
            "item" => Self::Item(
                words
                    .next()
                    .ok_or("Name an item, such as mynetwork:bench")?
                    .into(),
            ),
            _ => return Err(format!("There is no /build {verb}. Try /build help")),
        };
        match words.next() {
            None => Ok(command),
            Some(word) => Err(format!("\"{word}\" is one word too many")),
        }
    }
}

/// The area and mask of a ball or column whose lowest or middle block is `at`.
pub(crate) fn shape(at: Pos, radius: u32, height: Option<u32>) -> Option<(Selection, Mask)> {
    let around = Selection::new(at, at).grown(radius);
    let near = Mask::Near {
        center: at,
        radius,
        column: height.is_some(),
    };
    let area = match height {
        None => around,
        Some(height) => {
            let top = at[1].checked_add_unsigned(height.checked_sub(1)?)?;
            let (min, max) = (around.min(), around.max());
            Selection::new([min[0], at[1], min[2]], [max[0], top, max[2]])
        }
    };
    Some((area, near))
}

/// What a builder has marked and copied. It ends with the visit.
#[derive(Default)]
pub(crate) struct Marks {
    corners: [Option<Pos>; 2],
    pub(crate) clipboard: Option<Arc<Clipboard>>,
}

impl Marks {
    /// Set a corner and say what is selected now.
    pub(crate) fn corner(&mut self, first: bool, at: Pos) -> String {
        self.corners[usize::from(!first)] = Some(at);
        let [x, y, z] = at;
        let name = if first { 1 } else { 2 };
        let area = match self.area() {
            Some(area) => describe(&area),
            None => format!("Set corner {} too", 3 - name),
        };
        format!("Corner {name}: {x} {y} {z}. {area}")
    }

    pub(crate) fn area(&self) -> Option<Selection> {
        let [Some(a), Some(b)] = self.corners else {
            return None;
        };
        Some(Selection::new(a, b))
    }

    pub(crate) fn select(&mut self, area: Selection) -> String {
        self.corners = [Some(area.min()), Some(area.max())];
        describe(&area)
    }

    pub(crate) fn grow(&mut self, by: i32, side: Option<Direction>) -> Result<String, String> {
        let area = self.area().ok_or(NO_AREA)?;
        let next = match side {
            Some(Direction { axis, high }) => area.stretched(axis, high, by),
            None if by < 0 => area.shrunk(by.unsigned_abs()),
            None => Some(area.grown(by.unsigned_abs())),
        };
        Ok(self.select(next.ok_or("Nothing of the area would be left")?))
    }

    pub(crate) fn shift(&mut self, by: i32, to: Direction) -> Result<String, String> {
        let mut way = [0; 3];
        way[to.axis] = if to.high { by } else { -by };
        let next = self.area().ok_or(NO_AREA)?.moved(way);
        Ok(self.select(next.ok_or("The world ends there")?))
    }
}

pub(crate) const NO_AREA: &str = "Set two corners first, with /build wand or /build corner";

pub(crate) fn describe(area: &Selection) -> String {
    let [w, h, l] = area.size();
    format!(
        "Selected: {w} x {h} x {l}, {} blocks",
        grouped(area.volume())
    )
}

/// A number of changes in words.
pub(crate) fn changes(n: u64) -> String {
    format!("{} change{}", grouped(n), if n == 1 { "" } else { "s" })
}

/// 1234567 as 1,234,567.
pub(crate) fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Command {
        Command::parse(text).unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    #[test]
    fn commands_are_read_and_mistakes_explained() {
        assert_eq!(parse(""), Command::Help);
        let open = |project: &str, branch: &str| Command::Open {
            project: project.into(),
            branch: branch.into(),
        };
        assert_eq!(parse("open Castle"), open("Castle", "main"));
        assert_eq!(parse("open \"Old Town\" test"), open("Old Town", "test"));
        assert_eq!(
            parse("corner 2 -3 64 7"),
            Command::Corner {
                first: false,
                at: Some([-3, 64, 7])
            }
        );
        assert_eq!(
            parse("shrink 3 up"),
            Command::Grow {
                by: -3,
                side: Some(Direction {
                    axis: 1,
                    high: true
                })
            }
        );
        let Command::Edit {
            operation: Operation::Hollow { walls: 2, inside },
            ..
        } = parse("hollow 2")
        else {
            panic!("two walls");
        };
        assert_eq!(inside, Pattern::air());
        assert_eq!(
            parse("paste turn 1 mirror x noair"),
            Command::Paste {
                transform: Transform::IDENTITY.turned(1).mirrored_x(),
                air: false
            }
        );
        assert_eq!(parse("item demo:stool"), Command::Item("demo:stool".into()));
        for (text, reason) in [
            ("item", "Name an item"),
            ("dig", "There is no /build dig"),
            ("fill", "Name the blocks"),
            ("fill stnoe", "In \"stnoe\", character 1: unknown block"),
            ("fill stone dirt sand", "one word too many"),
            ("replace stone", "Name the blocks to write"),
            ("grow 0", "from 1 to 1024"),
            ("grow 2 left", "no direction"),
            ("ball 17 stone", "from 1 to 16"),
            ("undo last", "whole number"),
            ("open \"Old Town", "closing quote"),
            ("open Old Town x", "double quotes"),
            ("corner 1 2 3", "z must be"),
        ] {
            let error = Command::parse(text).unwrap_err();
            assert!(error.contains(reason), "{text}: {error}");
        }
    }

    #[test]
    fn corners_and_sides_change_the_area() {
        let mut marks = Marks::default();
        assert!(marks.grow(1, None).is_err());
        assert!(marks.corner(true, [4, 70, 4]).contains("Set corner 2 too"));
        let told = marks.corner(false, [0, 64, 0]);
        assert_eq!(told, "Corner 2: 0 64 0. Selected: 5 x 7 x 5, 175 blocks");
        let up = Direction {
            axis: 1,
            high: true,
        };
        marks.grow(3, Some(up)).unwrap();
        assert_eq!(marks.area(), Some(Selection::new([0, 64, 0], [4, 73, 4])));
        marks.grow(-2, None).unwrap();
        assert_eq!(marks.area(), Some(Selection::new([2, 66, 2], [2, 71, 2])));
        assert!(marks.grow(-1, None).is_err(), "nothing would be left");
        marks.shift(5, Direction { high: false, ..up }).unwrap();
        assert_eq!(marks.area(), Some(Selection::new([2, 61, 2], [2, 66, 2])));
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(grouped(32), "32");
    }

    #[test]
    fn a_view_points_in_one_direction() {
        for (yaw, pitch, axis, high) in [
            (0.0, 0.0, 2, true),
            (90.0, 10.0, 0, false),
            (180.0, 0.0, 2, false),
            (-90.0, 0.0, 0, true),
            (359.0, 0.0, 2, true),
            (0.0, 80.0, 1, false),
            (0.0, -80.0, 1, true),
        ] {
            assert_eq!(Direction::of_view(yaw, pitch), Direction { axis, high });
        }
    }

    #[test]
    fn a_ball_is_round_and_a_column_has_its_height() {
        use crate::edit::{Cell, States, grid::Registry};
        let registry: &dyn States = &Registry;
        let count = |radius, height| {
            let (area, mask) = shape([0, 64, 0], radius, height).unwrap();
            area.positions()
                .filter(|pos| mask.matches(registry, *pos, &Cell::default()))
                .count()
        };
        // Without the eight corners of the cube.
        assert_eq!(count(1, None), 19);
        // A square of nine without nothing: every corner is nearer than 1.5.
        assert_eq!(count(1, Some(4)), 36);
        assert!(count(5, None) < 11 * 11 * 11 * 6 / 10);
    }
}
