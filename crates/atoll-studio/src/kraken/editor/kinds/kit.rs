//! The hotbar is the first nine numbered slots in the saved kit. Equipment
//! uses distinct names and is available even in a smaller inventory.
use atoll_content::EquipmentSlot;
use atoll_ui::{Choice, Select};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    Kind, Page, fresh_id,
    grid::{self, Cell, Edit, Grid, Line, Panel},
    stack::{self, Block, Stack},
};
use crate::kraken::{
    Cms,
    editor::{
        Fields,
        controls::{Amount, Faces, MoreOptions, Problem, at},
        fields::{Definition, Errors, Form},
        kit_contents,
    },
    explorer::Sources,
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.kit",
    page: |page| rsx! { Kit {page} },
    check,
    name,
    shown: &[
        "/entries/*/slot",
        "/entries/*/item",
        "/entries/*/quantity",
        "/cooldown_seconds",
    ],
    more: &["/inventory_slots", "/entries/*/places"],
    technical: &["/entries/*/id"],
};

const GEAR: [(&str, &str, EquipmentSlot); 5] = [
    ("head", "Head", EquipmentSlot::Head),
    ("chest", "Chest", EquipmentSlot::Chest),
    ("legs", "Legs", EquipmentSlot::Legs),
    ("feet", "Feet", EquipmentSlot::Feet),
    ("off_hand", "Off hand", EquipmentSlot::OffHand),
];

fn gear(at: usize) -> Option<(&'static str, &'static str, EquipmentSlot)> {
    GEAR.get(at.checked_sub(36)?).copied()
}

fn slot(at: usize) -> Value {
    gear(at).map_or_else(|| json!(at), |(key, _, _)| json!(key))
}

fn cell(position: &Value) -> Option<usize> {
    if let Some(index) = position.as_u64().filter(|n| *n < 36) {
        return Some(index as usize);
    }
    let key = position.as_str()?;
    GEAR.iter()
        .position(|(name, _, _)| *name == key)
        .map(|i| i + 36)
}

fn label(at: usize) -> String {
    if let Some((_, name, _)) = gear(at) {
        name.into()
    } else if at < 9 {
        format!("Hotbar slot {}", at + 1)
    } else {
        format!("Slot {}", at + 1)
    }
}

fn stacks(doc: &Value) -> &[Value] {
    doc["entries"].as_array().map_or(&[], Vec::as_slice)
}

fn size(doc: &Value) -> usize {
    doc["inventory_slots"].as_u64().unwrap_or(36).clamp(1, 36) as usize
}

fn minimum(doc: &Value) -> usize {
    stacks(doc)
        .iter()
        .filter_map(|row| cell(&row["slot"]))
        .filter(|n| *n < 36)
        .max()
        .map_or(1, |i| i + 1)
}

fn index(rows: &[Value], at: usize) -> Option<usize> {
    rows.iter().position(|row| cell(&row["slot"]) == Some(at))
}

fn name(doc: &Value, path: &str) -> Option<String> {
    let parts = path.split('/').skip(1).collect::<Vec<_>>();
    Some(match parts.as_slice() {
        ["cooldown_seconds"] => "Waiting time".into(),
        ["inventory_slots"] => "Inventory size".into(),
        ["entries"] => "At least one item in the kit".into(),
        ["entries", i, field, ..] => {
            let row = &doc["entries"][i.parse::<usize>().ok()?];
            let slot = cell(&row["slot"]).map_or_else(|| "Equipment slot".into(), label);
            match *field {
                "quantity" => format!("{slot}, quantity"),
                "places" => format!("{slot}, block to place"),
                _ => slot,
            }
        }
        _ => return None,
    })
}

fn check(_: &Definition, doc: &Value) -> Errors {
    let mut errors = Errors::new();
    let mut occupied = std::collections::BTreeSet::new();
    for (i, row) in stacks(doc).iter().enumerate() {
        match cell(&row["slot"]) {
            Some(at) if (at >= 36 || at < size(doc)) && occupied.insert(at) => {
                if at >= 36 && row["quantity"] != 1 {
                    errors.insert(
                        format!("/entries/{i}/quantity"),
                        "Only one item fits here.".into(),
                    );
                }
            }
            _ => {
                errors.insert(
                    format!("/entries/{i}/slot"),
                    "Choose a free slot in this inventory.".into(),
                );
            }
        }
    }
    errors
}

fn lines(doc: &Value) -> Vec<Line> {
    let rows = stacks(doc);
    let draw = |at| {
        let stack = index(rows, at).map(|i| &rows[i]);
        Cell {
            at,
            name: label(at),
            item: stack.and_then(|row| row["item"].as_str().map(str::to_owned)),
            count: stack.and_then(|row| row["quantity"].as_u64()).unwrap_or(1),
            label: None,
            hint: gear(at).map(|(_, _, slot)| grid::Hint::Gear(slot)),
        }
    };
    let mut lines = vec![Line {
        heading: "Armour and off hand",
        cells: (36..41).map(draw).collect(),
    }];
    let size = size(doc);
    for start in (9..size).step_by(9) {
        lines.push(Line {
            heading: if start == 9 { "Inventory" } else { "" },
            cells: (start..(start + 9).min(size)).map(draw).collect(),
        });
    }
    lines.push(Line {
        heading: "Hotbar",
        cells: (0..size.min(9)).map(draw).collect(),
    });
    lines
}

/// Work on a copy. Both sides of a swap must fit before either side moves.
fn rearrange(
    doc: &Value,
    edit: Edit,
    fits: impl Fn(&Value, EquipmentSlot) -> Result<(), &'static str>,
) -> Result<Value, &'static str> {
    let mut rows = stacks(doc).to_vec();
    if let Edit::Move { to, copy, .. } = edit
        && (copy || (to >= size(doc) && gear(to).is_none()))
    {
        return Err("Choose a slot in this inventory.");
    }
    grid::change(&mut rows, "slot", slot, edit)?;
    if let Edit::Move { from, to, .. } = edit {
        for at in [from, to] {
            if let Some((_, _, equipment)) = gear(at)
                && let Some(i) = index(&rows, at)
            {
                fits(&rows[i], equipment)?;
            }
        }
    }
    Ok(Value::Array(rows))
}

fn put(doc: &Value, at: usize, item: String) -> Value {
    let mut rows = stacks(doc).to_vec();
    if let Some(i) = index(&rows, at) {
        rows[i]["item"] = Value::String(item);
    } else {
        rows.push(json!({"id":fresh_id("kitentry"),"slot":slot(at),"item":item,"quantity":1,"places":null}));
    }
    Value::Array(rows)
}

#[component]
fn Wait(form: Form) -> Element {
    let mut body = form.body;
    let mut own = use_signal(|| false);
    let time = at(&form, "/cooldown_seconds");
    let preset = match time.as_u64() {
        None if time.is_null() => "now",
        Some(60) => "60",
        Some(300) => "300",
        Some(3600) => "3600",
        _ => "own",
    };
    let choice = if own() { "own" } else { preset };
    rsx! {
        Select {id:"kr-wait",label:"Players can take it again after",value:choice,
            options:vec![
                Choice::new("now","At once"),Choice::new("60","1 minute"),Choice::new("300","5 minutes"),
                Choice::new("3600","1 hour"),Choice::new("own","Own time")
            ],
            on_select:move |next:String| {
                own.set(next=="own");
                match next.as_str() {
                    "now"=>body.write().remove("","cooldown_seconds"),
                    "own"=>if body.peek().payload["cooldown_seconds"].is_null() {
                        body.write().set("/cooldown_seconds",json!(30));
                    },
                    "60"|"300"|"3600"=>if let Ok(seconds)=next.parse::<u32>() {
                        body.write().set("/cooldown_seconds",json!(seconds));
                    },
                    _=>{}
                }
            } }
        if choice=="own" {
            Amount {form:form.clone(),path:"/cooldown_seconds",label:"Waiting time",unit:"seconds",hint:"Use 1 to 3,600 seconds."}
        }
        p {class:"ui-field-help","Each server tracks the wait separately and clears it on restart."}
    }
}

#[component]
fn Kit(page: Page) -> Element {
    let Page {
        form,
        payload,
        saved,
        writable,
        ..
    } = page;
    let cms = use_context::<Cms>();
    let faces = use_context::<Faces>();
    let mut body = form.body;
    let cursor = grid::use_cursor(Some(0));
    let count = size(&payload);
    let minimum = minimum(&payload);
    let selection = (cursor.selected)().filter(|at| *at < count || gear(*at).is_some());
    let path = selection
        .and_then(|at| index(stacks(&payload), at))
        .map(|i| format!("/entries/{i}"));
    let place = path.as_ref().map(|path| format!("{path}/places"));
    let change = use_callback(move |edit: Edit| {
        if !writable {
            return Err("You can only look at this kit.");
        }
        let next = rearrange(&body.peek().payload, edit, |row, equipment| {
            stack::can_equip(faces, row, equipment)
        })?;
        body.write().set("/entries", next);
        Ok(())
    });
    let sizes = (1..=36)
        .map(|n| {
            let mut choice = Choice::new(n.to_string(), n.to_string());
            choice.disabled = n < minimum;
            choice
        })
        .collect::<Vec<_>>();
    rsx! {
        aside {class:"ce-preview-column k-stack",aria_label:"Player inventory",
            div {class:"ce-inventory",
                div {class:"ce-chest",
                    Grid {form:form.clone(),lines:lines(&payload),label:"Kit inventory",cursor,writable,change}
                }
            }
            if stacks(&payload).is_empty() {
                p {class:"ui-field-help","Choose a slot and add an item to save this kit."}
            } else {
                details {class:"ui-disclosure",summary {"Items in this kit"} {kit_contents(cms,&form,&saved.draft)} }
            }
            Sources {id:saved.id,family:"atoll.kit",heading:"Where players get this kit"}
        }
        Fields {writable,
            if let Some(at)=selection {
                Panel {key:"{at}",form:form.clone(),cursor,at,name:label(at),filled:path.is_some(),copy:false,change,
                    Stack {form:form.clone(),path:path.clone(),equipment:gear(at).map(|(_,_,slot)|slot),
                        on_choose:move |id| {
                            if !writable {return;}
                            let next=put(&body.peek().payload,at,id);
                            body.write().set("/entries",next);
                            cursor.select(Some(at));
                        } }
                    if let Some(path)=&path {Problem {form:form.clone(),path:format!("{path}/slot")}}
                }
            }
            Wait {form:form.clone()}
            MoreOptions {form:form.clone(),paths:std::iter::once("/inventory_slots".to_owned()).chain(place.clone()).collect::<Vec<_>>(),
                Select {id:"kr-inventory-size",label:"Inventory size",value:count.to_string(),options:sizes,
                    hint:"Move items out of the last slots before making the inventory smaller.",
                    on_select:move |value:String|if let Ok(next)=value.parse::<usize>() && (minimum..=36).contains(&next) {
                        body.write().set("/inventory_slots",json!(next));
                        if selection.is_some_and(|at|at>=next && at<36) {cursor.select(None);}
                    } }
                if let Some(path)=place {Block {form:form.clone(),path}}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_usable_slots_are_drawn_and_the_hotbar_stays_at_the_bottom() {
        for size in 1..=36 {
            let layout = lines(&json!({"entries":[],"inventory_slots":size}));
            assert_eq!(layout.last().unwrap().heading, "Hotbar");
            let shown = layout
                .iter()
                .flat_map(|line| line.cells.iter().map(|cell| cell.at))
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(shown, (0..size).chain(36..41).collect());
            for at in shown {
                assert_eq!(cell(&slot(at)), Some(at));
            }
        }
        assert_eq!(cell(&json!(36)), None);
        assert_eq!(cell(&json!("main_hand")), None);
    }

    #[test]
    fn swaps_check_the_displaced_stack_and_do_not_rebuild_either_entry() {
        let doc = json!({"inventory_slots":9,"entries":[
            {"id":"one","item":"helmet","slot":"head","quantity":1,"places":"ice","future":4},
            {"id":"two","item":"sword","slot":4,"quantity":1,"future":9}
        ]});
        let swap = Edit::Move {
            from: 36,
            to: 4,
            copy: false,
        };
        assert_eq!(
            rearrange(&doc, swap, |row, equipment| {
                assert_eq!(row["item"], "sword");
                assert_eq!(equipment, EquipmentSlot::Head);
                Err("wrong equipment")
            }),
            Err("wrong equipment")
        );
        assert_eq!(doc["entries"][0]["slot"], "head");
        assert_eq!(minimum(&doc), 5);
        let moved = rearrange(
            &doc,
            Edit::Move {
                from: 36,
                to: 7,
                copy: false,
            },
            |_, _| unreachable!(),
        )
        .unwrap();
        let mut expected = doc["entries"].clone();
        expected[0]["slot"] = json!(7);
        assert_eq!(moved, expected);
        let mut edited = doc.clone();
        edited["entries"] = put(&doc, 4, "replacement".into());
        let mut expected = doc.clone();
        expected["entries"][1]["item"] = json!("replacement");
        assert_eq!(edited, expected);
        let added = put(&edited, 7, "helmet".into());
        assert_ne!(added[2]["id"], added[0]["id"]);
        assert_eq!(added[2]["slot"], 7);
    }

    #[test]
    fn a_smaller_inventory_still_allows_equipment_but_never_hides_a_stack() {
        let mut doc = json!({"inventory_slots":1,"entries":[
            {"slot":0,"quantity":1},{"slot":"off_hand","quantity":1}
        ]});
        assert!(check(&Definition::default(), &doc).is_empty());
        doc["entries"][0]["slot"] = json!(1);
        doc["entries"][1]["quantity"] = json!(2);
        let errors = check(&Definition::default(), &doc);
        assert!(errors.contains_key("/entries/0/slot"));
        assert!(errors.contains_key("/entries/1/quantity"));
    }
}
