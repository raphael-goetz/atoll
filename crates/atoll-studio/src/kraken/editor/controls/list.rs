//! Things in an order. Each has the name of what it is. People move them by
//! dragging or with the two arrow buttons, which work with the keyboard.

use atoll_ui::{Button, ButtonVariant, ControlSize, Glyph};
use dioxus::prelude::*;
use serde_json::Value;

use super::at;
use crate::kraken::editor::fields::Form;

pub(in crate::kraken::editor) fn moved<T: Clone>(rows: &[T], from: usize, to: usize) -> Vec<T> {
    let mut rows = rows.to_vec();
    if from < rows.len() && to < rows.len() {
        let row = rows.remove(from);
        rows.insert(to, row);
    }
    rows
}

/// Where the selection lands when one row is taken out and optionally
/// put back. Equal rows can still represent different moments or sounds.
pub(in crate::kraken::editor) fn after_move(
    selected: usize,
    from: usize,
    to: Option<usize>,
) -> Option<usize> {
    if selected == from {
        return to;
    }
    let remaining = selected - usize::from(from < selected);
    Some(remaining + usize::from(to.is_some_and(|to| to <= remaining)))
}

/// Keep an editor outside the list on the same row. Only removing the
/// selected row sends `None`.
pub(in crate::kraken::editor) type Follow = (usize, Callback<Option<usize>>);

/// `path` leads to a list. `row` draws one thing, `names` say what they are.
#[component]
pub(in crate::kraken::editor) fn Rows(
    form: Form,
    path: String,
    names: Vec<String>,
    row: Callback<usize, Element>,
    /// The last ones that have to stay.
    #[props(default)]
    least: usize,
    most: Option<usize>,
    /// "Add a line", and what a new one starts with. Without it the editor
    /// has a button of its own.
    add: Option<String>,
    #[props(default)] fresh: Value,
    /// Removes a thing when more has to go than its row.
    on_remove: Option<Callback<usize>>,
    on_copy: Option<Callback<usize>>,
    follow: Option<Follow>,
) -> Element {
    let mut body = form.body;
    let writable = form.writable;
    let mut lifted = use_signal(|| None::<usize>);
    let rows = at(&form, &path).as_array().cloned().unwrap_or_default();
    let count = rows.len();
    let keys = (0..count)
        .map(|i| body.read().row_key(&path, i))
        .collect::<Vec<_>>();
    let id = form.id(&path);
    let change = {
        let path = path.clone();
        use_callback(move |rows: Vec<Value>| {
            body.write().set(&path, Value::Array(rows));
        })
    };
    let shift = {
        let path = path.clone();
        use_callback(move |(from, to): (usize, usize)| {
            if writable && from < count && to < count {
                if let Some((selected, choose)) = follow {
                    choose.call(after_move(selected, from, Some(to)));
                }
                body.write().move_row(&path, from, Some(to));
            }
        })
    };
    let remove = {
        let path = path.clone();
        use_callback(move |index: usize| {
            if !writable || index >= count || count <= least {
                return;
            }
            if let Some(remove) = on_remove {
                remove.call(index);
            } else {
                if let Some((selected, choose)) = follow {
                    choose.call(after_move(selected, index, None));
                }
                body.write().move_row(&path, index, None);
            }
        })
    };
    rsx! {
        // A compact text field can own the path ID beside its formatting rows.
        div { id:"{id}-rows", class:"k-stack ce-rows",
            for index in 0..count {
                div { key:"{keys[index]}", class:"ce-row", role:"group", aria_label:names.get(index).cloned().unwrap_or_default(),
                    "data-lifted":(lifted()==Some(index)).to_string(),
                    ondragover:move |event| if lifted().is_some() { event.prevent_default() },
                    ondrop:move |event| {
                        let from = lifted.write().take();
                        if let Some(from) = from {
                            event.prevent_default();
                            if from != index { shift.call((from,index)); }
                        }
                    },
                    if writable && count > 1 {
                        span { class:"ce-grip", draggable:"true", aria_hidden:"true", title:"Drag to move",
                            ondragstart:move |_| lifted.set(Some(index)), ondragend:move |_| lifted.set(None), "⠿" }
                    }
                    div { class:"ce-row-body", {row.call(index)} }
                    div { class:"ce-row-tools",
                        if index > 0 {
                            Button { id:"{id}-up-{index}", label:"Move {names.get(index).cloned().unwrap_or_default()} up", icon:Glyph::ArrowUp, icon_only:true,
                                variant:ButtonVariant::Quiet, size:ControlSize::Small, on_press:move |_|shift.call((index,index-1)) }
                        }
                        if index + 1 < count {
                            Button { id:"{id}-down-{index}", label:"Move {names.get(index).cloned().unwrap_or_default()} down", icon:Glyph::ArrowDown, icon_only:true,
                                variant:ButtonVariant::Quiet, size:ControlSize::Small, on_press:move |_|shift.call((index,index+1)) }
                        }
                        if let Some(copy) = on_copy {
                            Button { id:"{id}-copy-{index}", label:"Copy {names.get(index).cloned().unwrap_or_default()}", icon:Glyph::Copy, icon_only:true,
                                variant:ButtonVariant::Quiet, size:ControlSize::Small, on_press:move |_| copy.call(index) }
                        }
                        if count > least {
                            Button { id:"{id}-remove-{index}", label:"Remove {names.get(index).cloned().unwrap_or_default()}", icon:Glyph::Close, icon_only:true,
                                variant:ButtonVariant::Quiet, size:ControlSize::Small,
                                on_press:move |_| remove.call(index) }
                        }
                    }
                }
            }
            if let Some(add) = add && most.is_none_or(|most|count<most) {
                Button { id:"{id}-add", label:add, icon:Glyph::Plus, variant:ButtonVariant::Quiet, size:ControlSize::Small,
                    on_press:{
                        let mut rows = rows.clone();
                        move |_| { rows.push(fresh.clone()); change.call(rows.clone()); }
                    } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unkeyed_rows_keep_separate_local_keys_while_they_move() {
        use crate::kraken::editor::fields::Body;
        let mut body = Body::new(json!([{"id":"first"}, {}, {}]));
        let keys = |body: &Body| (0..3).map(|i| body.row_key("", i)).collect::<Vec<_>>();
        let before = keys(&body);
        assert_ne!(before[1], before[2]);
        body.move_row("", 2, Some(0));
        assert_eq!(keys(&body), moved(&before, 2, 0));
        body.step(false);
        assert_eq!(keys(&body), before);
    }

    #[test]
    fn the_selection_follows_the_row_even_when_another_moves_across_it() {
        let rows = [json!("bell"), json!("thunder"), json!("chime")];
        for (selected, row) in rows.iter().enumerate() {
            for from in 0..rows.len() {
                for to in 0..rows.len() {
                    let at = after_move(selected, from, Some(to)).unwrap();
                    assert_eq!(&moved(&rows, from, to)[at], row);
                }
                let mut left = rows.to_vec();
                left.remove(from);
                let current = after_move(selected, from, None).map(|at| &left[at]);
                assert_eq!(current, (from != selected).then_some(row));
            }
        }
    }

    #[test]
    fn a_moved_thing_lands_where_it_was_dropped() {
        let rows = [json!(1), json!(2), json!(3)];
        assert_eq!(moved(&rows, 0, 2), [json!(2), json!(3), json!(1)]);
        assert_eq!(moved(&rows, 2, 0), [json!(3), json!(1), json!(2)]);
        assert_eq!(moved(&rows, 5, 0), rows);
    }
}
