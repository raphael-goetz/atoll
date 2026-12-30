//! An authored stack, shared by kits and rewards. Check replacements before
//! changing the document so a refusal cannot destroy a larger stack.
use atoll_content::{EquipmentSlot, Item};
use atoll_ui::{Button, ButtonVariant, Choice, Select};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::grid::IconFor;
use crate::kraken::{
    Cms,
    editor::{
        controls::{
            Changes, Faces, Problem, at,
            picker::{self, Choosing, EntryPicker},
            problem,
        },
        fields::Form,
        settle,
    },
};

fn read(faces: Faces, id: &str) -> Option<Item> {
    let payload = if let Some(("atoll.item", name)) = settle::wished_entry(id) {
        super::start("atoll.item", name)?
    } else {
        faces.0.read().get(id)?.payload.clone()
    };
    serde_json::from_value(payload).ok()
}

pub(super) fn fits(
    item: Option<&Item>,
    quantity: u64,
    equipment: Option<EquipmentSlot>,
) -> Result<(), &'static str> {
    if equipment.is_some() && quantity != 1 {
        return Err("Only one item fits here. Set the quantity to 1 first.");
    }
    let Some(item) = item else {
        return Err("Couldn’t check that item. Try choosing it again.");
    };
    if let Some(slot) = equipment
        && item.components.equippable.as_ref().map(|gear| gear.slot) != Some(slot)
    {
        return Err("This item doesn’t fit here. Check its equipment slot in the item editor.");
    }
    if quantity > u64::from(item.stack_limit()) {
        return Err(
            "This item stacks to less than the current quantity. Lower the quantity first.",
        );
    }
    Ok(())
}

pub(super) fn can_equip(
    faces: Faces,
    row: &Value,
    equipment: EquipmentSlot,
) -> Result<(), &'static str> {
    let id = row["item"].as_str().unwrap_or_default();
    let quantity = row["quantity"].as_u64().unwrap_or_default();
    fits(read(faces, id).as_ref(), quantity, Some(equipment))
}

/// An empty place gets no quantity control until it has an item.
#[component]
pub(super) fn Stack(
    form: Form,
    path: Option<String>,
    equipment: Option<EquipmentSlot>,
    on_choose: EventHandler<String>,
) -> Element {
    let cms = use_context::<Cms>();
    let faces = use_context::<Faces>();
    let changes = use_context::<Changes>().0;
    let mut choosing = use_signal(|| false);
    let mut checking = use_signal(|| false);
    let mut notice = use_signal(String::new);
    let mut body = form.body;
    let row = path
        .as_deref()
        .map(|path| at(&form, path))
        .unwrap_or_default();
    let id = row["item"].as_str().unwrap_or_default().to_owned();
    picker::use_names(&form, vec![id.clone()]);
    let count = row["quantity"].as_u64().unwrap_or(1);
    let item = read(faces, &id);
    let label =
        picker::name_of(&form, "atoll.item", &id).unwrap_or_else(|| "Choose an item".into());
    let limit = if equipment.is_some() {
        1
    } else {
        item.as_ref().map_or(1, Item::stack_limit)
    };
    let mut choices = (1..=limit)
        .map(|n| Choice::new(n.to_string(), n.to_string()))
        .collect::<Vec<_>>();
    if count > u64::from(limit) || count == 0 {
        choices.push(Choice::new(count.to_string(), count.to_string()));
    }
    let choose = {
        let def = form.def.clone();
        move |next: String| {
            choosing.set(false);
            let def = def.clone();
            let tick = body.peek().tick;
            let draft = changes.peek().clone();
            checking.set(true);
            spawn(async move {
                if next.starts_with("cnt_") && !faces.0.peek().contains_key(&next) {
                    faces.load(cms, &def, &draft, vec![next.clone()]).await;
                }
                checking.set(false);
                if body.peek().tick != tick {
                    notice.set("The contents changed. Choose the item again.".into());
                    return;
                }
                match fits(read(faces, &next).as_ref(), count, equipment) {
                    Ok(()) => {
                        notice.set(String::new());
                        on_choose.call(next);
                    }
                    Err(message) => notice.set(message.into()),
                }
            });
        }
    };
    rsx! {
        div {class:"kr-stack",
            span {class:"ui-field-label",id:"kr-stack-label","Item"}
            button {id:"kr-stack-item",class:"ce-choice",r#type:"button",aria_haspopup:"dialog",
                aria_labelledby:"kr-stack-label kr-stack-item",disabled:checking(),
                onclick:move |_| {notice.set(String::new());choosing.set(true);},
                if !id.is_empty() { span { class:"ce-look",aria_hidden:"true",IconFor { item:id.clone() } } }
                span { "{label}" }
            }
            if choosing() {
                Choosing {form:form.clone(),id:"kr-stack",family:"atoll.item",selected:id,
                    on_close:move |_|choosing.set(false),on_choose:choose}
            }
            if checking() { p {role:"status","Checking the item…"} }
            if !notice().is_empty() { p {class:"ui-field-help",role:"alert","{notice}"} }
            if let Some(path)=path {
                Problem {form:form.clone(),path:format!("{path}/item")}
                if (equipment.is_none() && limit>1) || count != 1 {
                    Select { id:form.id(&format!("{path}/quantity")),label:"Quantity",value:count.to_string(),options:choices,
                        disabled:item.is_none() || checking(),error:problem(&form,&format!("{path}/quantity")),
                        hint:item.as_ref().map(|_|format!("Up to {limit} in one stack.")),
                        on_select:{
                            let path=format!("{path}/quantity");
                            move |value:String| if let Ok(n)=value.parse::<u8>() && (1..=limit).contains(&n) {
                                notice.set(String::new());
                                body.write().set(&path,json!(n));
                            }
                        } }
                } else if equipment.is_some() {
                    p {class:"ui-field-help","One item goes in this slot."}
                } else if item.is_some() {
                    p {class:"ui-field-help","One item per stack."}
                }
            }
        }
    }
}

#[component]
pub(super) fn Block(form: Form, path: String) -> Element {
    let mut body = form.body;
    rsx! {
        EntryPicker {form:form.clone(),path:path.clone(),family:"atoll.block",label:"Block this item places",hint:"Optional. The game decides when players can place it."}
        if !at(&form,&path).is_null() {
            Button {label:"Remove block",variant:ButtonVariant::Quiet,on_press:move |_|body.write().set(&path,Value::Null)}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_quantity_and_the_declared_equipment_slot_must_fit() {
        let mut item: Item = serde_json::from_value(json!({
            "display_name":[{"text":"Cap"}],"material":"minecraft:paper",
            "components":{"max_stack_size":8,"equippable":{"slot":"head"}}
        }))
        .unwrap();
        assert!(fits(Some(&item), 1, Some(EquipmentSlot::Head)).is_ok());
        assert!(fits(Some(&item), 2, Some(EquipmentSlot::Head)).is_err());
        assert!(fits(Some(&item), 1, Some(EquipmentSlot::OffHand)).is_err());
        assert!(fits(Some(&item), 8, None).is_ok());
        assert!(fits(Some(&item), 9, None).is_err());
        item.components.equippable = None;
        assert!(fits(Some(&item), 1, Some(EquipmentSlot::Head)).is_err());
        assert!(fits(None, 1, Some(EquipmentSlot::Head)).is_err());
    }
}
