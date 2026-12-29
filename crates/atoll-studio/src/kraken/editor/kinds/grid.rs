//! A chest and a player inventory share the same keyboard and drag gestures.
//! Their contents stay in the document, including everything a picture omits.
use atoll_content::EquipmentSlot;
use atoll_ui::{Button, ButtonVariant, Glyph, Icon};
use dioxus::{html::Modifiers, prelude::*};
use serde_json::Value;

use crate::kraken::{
    Picture,
    editor::{
        controls::{Faces, picker, text},
        fields::Form,
    },
};

#[derive(Clone, PartialEq)]
pub(super) struct Cell {
    pub at: usize,
    pub name: String,
    pub item: Option<String>,
    pub label: Option<String>,
    pub count: u64,
    pub hint: Option<Hint>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Hint {
    Gear(EquipmentSlot),
    Previous,
    Next,
}

impl Hint {
    /// Shapes fit a narrow cell without squeezing a word into nine columns.
    /// The full name remains on the button and in the editing panel.
    fn draw(self) -> Element {
        let outline = match self {
            Self::Previous => "M1 8l6-6v4h8v4H7v4z",
            Self::Next => "M15 8L9 2v4H1v4h8v4z",
            Self::Gear(EquipmentSlot::Head) => "M2 5h2V3h8v2h2v8h-3V8H5v5H2z",
            Self::Gear(EquipmentSlot::Chest) => "M1 4h2V2h3v3h4V2h3v2h2v4h-3v6H4V8H1z",
            Self::Gear(EquipmentSlot::Legs) => "M3 2h10v12H9V7H7v7H3z",
            Self::Gear(EquipmentSlot::Feet) => "M3 4h4v9H1v-3h2zM9 4h4v6h2v3H9z",
            Self::Gear(EquipmentSlot::OffHand) => "M2 2h12v8h-2v2h-2v2H6v-2H4v-2H2z",
            Self::Gear(_) => return rsx! {},
        };
        rsx! { svg { view_box:"0 0 16 16",width:"100%",height:"100%",shape_rendering:"crispEdges",
            path {fill:"currentColor",d:outline}
        } }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Line {
    pub heading: &'static str,
    pub cells: Vec<Cell>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Edit {
    Empty(usize),
    Move { from: usize, to: usize, copy: bool },
}

pub(super) type Change = Callback<Edit, Result<(), &'static str>>;

/// Move an entire authored row, preserving its order and identity. Swapping
/// changes only the two positions. A copy must never replace another stack.
pub(super) fn change(
    rows: &mut Vec<Value>,
    field: &str,
    position: impl Fn(usize) -> Value,
    edit: Edit,
) -> Result<(), &'static str> {
    let source = match edit {
        Edit::Empty(at) | Edit::Move { from: at, .. } => position(at),
    };
    let Some(index) = rows.iter().position(|row| row[field] == source) else {
        return Err("Choose a filled slot first.");
    };
    let Edit::Move { to, copy, .. } = edit else {
        rows.remove(index);
        return Ok(());
    };
    let destination = position(to);
    if source == destination {
        return Ok(());
    }
    let other = rows.iter().position(|row| row[field] == destination);
    if copy {
        if other.is_some() {
            return Err("Choose an empty place for the copy.");
        }
        let mut row = rows[index].clone();
        row[field] = destination;
        rows.push(row);
    } else {
        if let Some(other) = other {
            rows[other][field] = source;
        }
        rows[index][field] = destination;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
struct Lift {
    from: usize,
    copy: bool,
    drag: bool,
    tick: u64,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Cursor {
    pub selected: Signal<Option<usize>>,
    lifted: Signal<Option<Lift>>,
    pub message: Signal<String>,
}

pub(super) fn use_cursor(first: Option<usize>) -> Cursor {
    Cursor {
        selected: use_signal(|| first),
        lifted: use_signal(|| None),
        message: use_signal(String::new),
    }
}

impl Cursor {
    pub(super) fn select(mut self, next: Option<usize>) {
        self.selected.set(next);
        self.lifted.set(None);
        self.message.set(String::new());
    }

    fn close(self, at: usize) {
        self.select(None);
        crate::maps::focus(&format!("kr-cell-{at}"));
    }

    fn apply(mut self, edit: Edit, change: Change, at: usize) {
        self.lifted.set(None);
        match change.call(edit) {
            Ok(()) => {
                self.selected.set(Some(at));
                self.message.set(
                    match edit {
                        Edit::Empty(_) => "Emptied.",
                        Edit::Move { copy: true, .. } => "Copied.",
                        Edit::Move { .. } => "Moved.",
                    }
                    .into(),
                );
                crate::maps::focus(&format!("kr-cell-{at}"));
            }
            Err(problem) => self.message.set(problem.into()),
        }
    }

    fn drop_at(mut self, at: usize, tick: u64, change: Change) {
        let lifted = self.lifted.write().take();
        match lifted {
            Some(lift) if lift.tick != tick => self
                .message
                .set("The contents changed. Choose again.".into()),
            Some(Lift { from, copy, .. }) if from != at => {
                self.apply(Edit::Move { from, to: at, copy }, change, at)
            }
            _ => self.select(Some(at)),
        }
    }
}

/// Positions in the document need not follow the screen order. In a kit,
/// for example, the hotbar comes last on screen.
fn neighbor(lines: &[Line], at: usize, key: Key) -> Option<usize> {
    let (row, col) = lines.iter().enumerate().find_map(|(i, line)| {
        line.cells
            .iter()
            .position(|cell| cell.at == at)
            .map(|col| (i, col))
    })?;
    let here = &lines[row].cells;
    let (row, col) = match key {
        Key::ArrowUp => (row.saturating_sub(1), col),
        Key::ArrowDown => ((row + 1).min(lines.len() - 1), col),
        Key::ArrowLeft => (row, col.saturating_sub(1)),
        Key::ArrowRight => (row, col + 1),
        Key::Home => (row, 0),
        Key::End => (row, here.len() - 1),
        _ => return None,
    };
    let cells = &lines[row].cells;
    cells.get(col).or_else(|| cells.last()).map(|cell| cell.at)
}

#[component]
pub(super) fn IconFor(item: String) -> Element {
    let faces = use_context::<Faces>().0;
    let known = faces.read();
    let face = known.get(&item);
    if let Some(picture) = face.and_then(|face| face.picture.clone()) {
        return rsx! { Picture { schema:"atoll.item", payload:picture } };
    }
    let material = face
        .and_then(|face| face.payload["material"].as_str())
        .unwrap_or_default();
    if let Some(art) = game_icon(material) {
        return art;
    }
    // Original silhouettes for simple items without pictures of their own.
    let symbol = match material {
        "minecraft:paper" => Glyph::Files,
        "minecraft:shield" => Glyph::Shield,
        "minecraft:clock" => Glyph::Clock,
        _ => Glyph::Box,
    };
    rsx! { Icon { glyph:symbol, size:24 } }
}

/// Small, original signs for the game templates and their opener. A model
/// chosen by the author always takes precedence.
fn game_icon(material: &str) -> Option<Element> {
    let drawing = match material {
        "minecraft:red_banner" => rsx! {
            path {fill:"#56351d",d:"M3 1h2v14H3z"}
            path {fill:"#9f1f30",d:"M5 2h5v1h4v7h-4V9H5z"}
            path {fill:"#ff635a",d:"M5 2h5v5H5zM10 3h4v2h-4z"}
        },
        "minecraft:leather_boots" => rsx! {
            path {fill:"#482b22",d:"M3 2h4v12H1v-4h2zM9 2h4v8h2v4H9z"}
            path {fill:"#b36533",d:"M4 3h2v9H2v-1h2zM10 3h2v8h2v1h-4z"}
            path {fill:"#ffd788",d:"M3 4h4v2H3zM9 4h4v2H9z"}
        },
        "minecraft:lantern" => rsx! {
            path {fill:"#323343",d:"M6 1h4v3h2v2h1v7h-1v2H4v-2H3V6h1V4h2z"}
            path {fill:"#ff9437",d:"M4 7h8v6H4z"}
            path {fill:"#fff090",d:"M6 8h4v4H6zM7 2h2v2H7z"}
        },
        "minecraft:slime_ball" => rsx! {
            path {fill:"#205744",d:"M5 2h6v1h2v2h1v6h-1v2h-2v1H5v-1H3v-2H2V5h1V3h2z"}
            path {fill:"#81db5b",d:"M5 3h6v2h2v5h-2v2H5v-2H3V5h2z"}
            path {fill:"#e5ffe1",d:"M5 5h4v1H6v2H5z"}
        },
        "minecraft:compass" => rsx! {
            path {fill:"#373243",d:"M5 1h6v2h2v2h2v6h-2v2h-2v2H5v-2H3v-2H1V5h2V3h2z"}
            path {fill:"#ebedda",d:"M6 3h4v1h2v2h1v4h-1v2h-2v1H6v-1H4v-2H3V6h1V4h2z"}
            path {fill:"#234773",d:"M5 11l2-4 2 2z"}
            path {fill:"#bc1d2c",d:"M11 5L9 9 7 7z"}
        },
        _ => return None,
    };
    Some(rsx! {
        svg { view_box:"0 0 16 16",width:"100%",height:"100%",shape_rendering:"crispEdges",aria_hidden:"true",
            {drawing}
        }
    })
}

#[component]
pub(super) fn Grid(
    form: Form,
    lines: Vec<Line>,
    label: String,
    writable: bool,
    mut cursor: Cursor,
    change: Change,
) -> Element {
    let body = form.body;
    let mut ids = lines
        .iter()
        .flat_map(|line| &line.cells)
        .filter_map(|cell| cell.item.clone())
        .collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    picker::use_names(&form, ids);
    let mut stop = use_signal(|| (cursor.selected)().unwrap_or_default());
    let active = (cursor.selected)().unwrap_or_else(|| stop());
    let mut cells = lines.iter().flat_map(|line| &line.cells);
    let active = if cells.any(|cell| cell.at == active) {
        active
    } else {
        lines
            .first()
            .and_then(|line| line.cells.first())
            .map_or(0, |cell| cell.at)
    };
    let key = {
        let lines = lines.clone();
        use_callback(move |(event, at, filled): (KeyboardEvent, usize, bool)| {
            if event.is_composing() || !event.default_action_enabled() {
                return;
            }
            let shift = event.modifiers() == Modifiers::SHIFT;
            if !event.modifiers().is_empty() && !shift {
                return;
            }
            match event.key() {
                Key::Escape => {
                    stop.set(at);
                    cursor.close(at);
                }
                Key::Delete if writable && filled => cursor.apply(Edit::Empty(at), change, at),
                key => {
                    let Some(to) = neighbor(&lines, at, key) else {
                        return;
                    };
                    if shift && writable && filled && to != at {
                        cursor.apply(
                            Edit::Move {
                                from: at,
                                to,
                                copy: false,
                            },
                            change,
                            to,
                        );
                    } else if !shift {
                        stop.set(to);
                        cursor.selected.set(Some(to));
                        crate::maps::focus(&format!("kr-cell-{to}"));
                    }
                }
            }
            event.prevent_default();
            event.stop_propagation();
        })
    };
    let draw = |cell: &Cell| {
        let at = cell.at;
        let filled = cell.item.is_some();
        let item = cell
            .item
            .as_deref()
            .and_then(|id| picker::name_of(&form, "atoll.item", id))
            .unwrap_or_else(|| {
                if filled {
                    "Item".into()
                } else {
                    "Empty".into()
                }
            });
        let hint = cell.hint.filter(|_| !filled);
        let mut description = if matches!(hint, Some(Hint::Previous | Hint::Next)) {
            cell.name.clone()
        } else {
            format!("{}, {item}", cell.name)
        };
        if cell.count > 1 {
            description.push_str(&format!(" × {}", cell.count));
        }
        if let Some(label) = &cell.label {
            description.push_str(&format!(", {}", text::plain(label)));
        }
        rsx! {
            div { key:"{at}", role:"gridcell", class:"ce-square",
                button { id:"kr-cell-{at}", r#type:"button", class:"ce-cell",
                    aria_label:description, title:hint.map(|_|cell.name.clone()), aria_pressed:((cursor.selected)()==Some(at)).to_string(),
                    tabindex:if at==active {"0"} else {"-1"},
                    draggable:if writable && filled {"true"} else {"false"},
                    "data-held":(cursor.lifted)().is_some_and(|lift|lift.from==at).to_string(),
                    onkeydown:move |event| key.call((event,at,filled)),
                    onclick:move |_| {
                        stop.set(at);
                        let tick = body.peek().tick;
                        if writable {cursor.drop_at(at,tick,change);}
                        else {cursor.select(Some(at));}
                    },
                    ondragstart:move |event| {
                        if !writable || !filled { event.prevent_default(); return; }
                        cursor.lifted.set(Some(Lift {from:at,copy:false,drag:true,tick:body.peek().tick}));
                    },
                    ondragover:move |event| if writable && (cursor.lifted)().is_some_and(|lift|lift.drag) {event.prevent_default();},
                    ondrop:move |event| {
                        if writable && (cursor.lifted)().is_some_and(|lift|lift.drag) {
                            event.prevent_default();
                            let tick = body.peek().tick;
                            cursor.drop_at(at,tick,change);
                        }
                    },
                    ondragend:move |_| cursor.lifted.set(None),
                    if let Some(id) = &cell.item {
                        span { class:"ce-cell-art", aria_hidden:"true", IconFor { item:id.clone() } }
                        if cell.count>1 { span { class:"ce-count", "{cell.count}" } }
                    } else if let Some(hint)=hint {
                        span {class:"ce-cell-art ce-cell-hint",aria_hidden:"true",{hint.draw()}}
                    }
                }
                if filled {
                    span { class:"ce-hover", aria_hidden:"true",
                        if let Some(label) = &cell.label { {text::drawn(label)} } else { "{item}" }
                    }
                }
            }
        }
    };
    rsx! {
        div { class:"ce-board", role:"grid", aria_label:label,
            for (index,line) in lines.iter().enumerate() {
                if !line.heading.is_empty() { div { class:"ce-inventory-label", aria_hidden:"true", "{line.heading}" } }
                div { key:"{index}", role:"row", class:"ce-grid-line",
                    for cell in &line.cells { {draw(cell)} }
                }
            }
        }
        if writable {
            p { class:"ui-field-help", role:"status",
                if let Some(lift) = (cursor.lifted)() {
                    if lift.copy { "Choose an empty place for the copy. Escape cancels." }
                    else { "Choose where to move it. Escape cancels." }
                } else if !(cursor.message)().is_empty() { "{(cursor.message)()}" }
                else { "Drag or use Shift and the arrow keys to move. Delete empties a slot." }
            }
        }
    }
}

#[component]
pub(super) fn Panel(
    form: Form,
    mut cursor: Cursor,
    at: usize,
    name: String,
    filled: bool,
    copy: bool,
    change: Change,
    children: Element,
) -> Element {
    let body = form.body;
    let mut lift = move |copy| {
        cursor.lifted.set(Some(Lift {
            from: at,
            copy,
            drag: false,
            tick: body.peek().tick,
        }));
        crate::maps::focus(&format!("kr-cell-{at}"));
    };
    rsx! {
        section { class:"kr-stack", aria_label:"{name}",
            onkeydown:move |event| if event.key()==Key::Escape && event.default_action_enabled() {
                event.stop_propagation();
                event.prevent_default();
                cursor.close(at);
            },
            div { class:"ui-row ce-between",
                h3 { "{name}" }
                Button { label:"Close", icon:Glyph::Close, icon_only:true, variant:ButtonVariant::Quiet, on_press:move |_|cursor.close(at) }
            }
            {children}
            if filled {
                div { class:"ui-row",
                    Button { id:"kr-move-cell", label:"Move", on_press:move |_| lift(false) }
                    if copy {
                        Button { id:"kr-copy-cell", label:"Copy cell", icon:Glyph::Copy, on_press:move |_| lift(true) }
                    }
                    Button { id:"kr-empty-cell", label:if copy {"Empty cell"} else {"Empty slot"},
                        on_press:move |_|cursor.apply(Edit::Empty(at),change,at) }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn moving_swaps_only_positions_and_copy_never_overwrites() {
        let first = json!({"index":8,"label":{"packaged":"Shop","translations":{"de":"Laden"}},"action":{"kind":"future"}});
        let second = json!({"index":2,"extra":42});
        let mut rows = vec![first.clone(), second.clone()];
        let place = |at| json!(at);
        let move_to = |from, to, copy| Edit::Move { from, to, copy };
        assert!(change(&mut rows, "index", place, move_to(8, 2, true)).is_err());
        assert_eq!(rows, [first.clone(), second.clone()]);
        change(&mut rows, "index", place, move_to(8, 2, false)).unwrap();
        assert_eq!(rows[0]["index"], 2);
        assert_eq!(rows[1]["index"], 8);
        change(&mut rows, "index", place, move_to(2, 4, true)).unwrap();
        assert_eq!(rows[2]["action"], first["action"]);
        assert_eq!(rows[2]["label"], first["label"]);
        change(&mut rows, "index", place, Edit::Empty(4)).unwrap();
        change(&mut rows, "index", place, move_to(2, 8, false)).unwrap();
        assert_eq!(rows, [first, second]);
    }

    #[test]
    fn arrows_follow_visible_rows_without_wrapping_or_entering_missing_cells() {
        let row = |positions: Vec<usize>| Line {
            heading: "",
            cells: positions
                .into_iter()
                .map(|at| Cell {
                    at,
                    name: String::new(),
                    item: None,
                    label: None,
                    count: 0,
                    hint: None,
                })
                .collect(),
        };
        let rows = [row(vec![9, 10, 11]), row(vec![0, 1])];
        assert_eq!(neighbor(&rows, 9, Key::ArrowLeft), Some(9));
        assert_eq!(neighbor(&rows, 11, Key::ArrowRight), Some(11));
        assert_eq!(neighbor(&rows, 11, Key::ArrowDown), Some(1));
        assert_eq!(neighbor(&rows, 0, Key::ArrowUp), Some(9));
    }
}
