//! A menu opens on the chest. The array position of a stack is independent
//! of the cell it occupies, and is never used as a visible number.
pub(in crate::kraken) mod games;
mod openers;
pub(in crate::kraken) mod rows;

use atoll_ui::{Button, ButtonVariant, Choice, Glyph, Select, Tabs};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    Kind, Page,
    grid::{self, Cell, Grid, Line, Panel},
    title,
};
use crate::kraken::{
    Picture,
    editor::{
        Fields,
        controls::{
            ActionField, Faces, Group, Languages, MoreOptions, Problem, Rows, TextBox, at,
            picker::{self, Choosing, EntryPicker},
            text as words,
        },
        fields::{Definition, Errors, Form},
    },
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.menu",
    page: |page| {
        rsx! {
            if rows::chosen(&page.payload).is_some() { rows::Listed {page} } else { Menu {page} }
        }
    },
    check,
    name,
    shown: &[
        "/pages/*/title",
        "/pages/*/rows",
        "/pages/*/slots/*/index",
        "/pages/*/slots/*/item",
        "/pages/*/slots/*/label",
        "/pages/*/slots/*/action",
        "/list",
        "/opened_by",
    ],
    more: &[
        "/locales",
        "/pages/*/background/font",
        "/pages/*/background/glyph",
    ],
    technical: &[],
};

fn cells(page: &Value) -> &[Value] {
    page["slots"].as_array().map_or(&[], Vec::as_slice)
}

fn cell_name(at: usize) -> String {
    format!("Row {}, cell {}", at / 9 + 1, at % 9 + 1)
}

fn name(document: &Value, path: &str) -> Option<String> {
    let parts = path.split('/').skip(1).collect::<Vec<_>>();
    Some(match parts.as_slice() {
        ["opened_by", ..] => "An item that opens the menu".into(),
        ["list"] => "What players see".into(),
        ["pages", p, field, rest @ ..] => {
            let p = p.parse::<usize>().ok()?;
            let what = match *field {
                "background" => "the background picture".into(),
                "rows" => "the number of rows".into(),
                "title" => "the title".into(),
                "slots" => match rest
                    .first()
                    .and_then(|index| index.parse::<usize>().ok())
                    .and_then(|i| document["pages"][p]["slots"][i]["index"].as_u64())
                {
                    Some(at) => cell_name(at.min(53) as usize).to_lowercase(),
                    None => "at least one item".into(),
                },
                _ => return None,
            };
            format!("Page {}, {what}", p + 1)
        }
        _ => return None,
    })
}

fn check(_: &Definition, document: &Value) -> Errors {
    let mut errors = Errors::new();
    for (p, page) in document["pages"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        words::check(document, &format!("/pages/{p}/title"), true, &mut errors);
        let mut occupied = std::collections::BTreeSet::new();
        let size = page["rows"].as_u64().unwrap_or_default().min(6) * 9;
        for (i, slot) in cells(page).iter().enumerate() {
            let path = format!("/pages/{p}/slots/{i}");
            words::check(document, &format!("{path}/label"), true, &mut errors);
            let at = slot["index"].as_u64().unwrap_or(54);
            if at >= size || !occupied.insert(at) {
                errors.insert(
                    format!("{path}/index"),
                    "Choose a free cell on this page.".into(),
                );
            }
        }
        if page["background"].is_object()
            && page["background"]["glyph"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty())
        {
            errors.insert(
                format!("/pages/{p}/background/glyph"),
                "Choose a picture from the font.".into(),
            );
        }
    }
    errors
}

fn rows_needed(page: &Value) -> usize {
    cells(page)
        .iter()
        .filter_map(|cell| cell["index"].as_u64())
        .max()
        .map_or(1, |i| i.min(53) as usize / 9 + 1)
}

fn position(page: &Value, at: usize) -> Option<usize> {
    cells(page)
        .iter()
        .position(|row| row["index"].as_u64() == Some(at as u64))
}

fn row_count(page: &Value) -> usize {
    page["rows"].as_u64().unwrap_or(3).clamp(1, 6) as usize
}

#[derive(Default)]
struct Arrows {
    previous: Option<usize>,
    next: Option<usize>,
    extra_row: bool,
    missing: bool,
}

/// Match the server's add_paging. The server owns these arrows, so they
/// never occupy a slot in the author's document or move with an item.
fn arrows(page: &Value, p: usize, total: usize) -> Arrows {
    let count = row_count(page);
    let back = p > 0;
    let forward = p + 1 < total;
    let needed = usize::from(back) + usize::from(forward);
    if needed == 0 {
        return Arrows::default();
    }
    let end = count * 9;
    let mut free = (end - 9..end).filter(|at| position(page, *at).is_none());
    let short = free.clone().count() < needed;
    if short && count < 6 {
        return Arrows {
            extra_row: true,
            ..Arrows::default()
        };
    }
    Arrows {
        previous: if back { free.next() } else { None },
        next: if forward { free.next_back() } else { None },
        missing: short,
        extra_row: false,
    }
}

fn lines(form: &Form, page: &Value, p: usize, turns: &Arrows) -> Vec<Line> {
    let count = row_count(page);
    (0..count)
        .map(|row| Line {
            heading: "",
            cells: (9 * row..9 * row + 9)
                .map(|at| {
                    let index = position(page, at);
                    let (name, hint) = if turns.previous == Some(at) {
                        (
                            format!("{}, previous page arrow", cell_name(at)),
                            Some(grid::Hint::Previous),
                        )
                    } else if turns.next == Some(at) {
                        (
                            format!("{}, next page arrow", cell_name(at)),
                            Some(grid::Hint::Next),
                        )
                    } else {
                        (cell_name(at), None)
                    };
                    Cell {
                        at,
                        name,
                        item: index
                            .and_then(|i| page["slots"][i]["item"].as_str().map(str::to_owned)),
                        label: index
                            .map(|i| words::shown(form, &format!("/pages/{p}/slots/{i}/label"))),
                        count: 1,
                        hint,
                    }
                })
                .collect(),
        })
        .collect()
}

fn new_slot(document: &Value, at: usize, item: &str, label: &str) -> Value {
    json!({"index":at,"item":item,"label":words::fresh(document,&title(label)),"action":null})
}

#[component]
fn Menu(page: Page) -> Element {
    let whole = page.clone();
    let Page {
        form,
        writable,
        saved,
        payload,
        dirty,
        ..
    } = page;
    let mut body = form.body;
    let mut which = use_signal(|| 0_usize);
    let mut adding = use_signal(|| false);
    let cursor = grid::use_cursor(None);
    let total = payload["pages"].as_array().map_or(0, Vec::len);
    let p = which().min(total.saturating_sub(1));
    let follow = use_callback(move |next: Option<usize>| {
        if next.is_none() {
            cursor.select(None);
        }
        which.set(next.unwrap_or_else(|| p.min(total.saturating_sub(2))));
    });
    let page = &payload["pages"][p];
    let path = format!("/pages/{p}");
    let title_path = format!("{path}/title");
    let title = words::shown(&form, &title_path);
    let count = row_count(page);
    let turns = arrows(page, p, total);
    let blocked = (0..total).find(|i| arrows(&payload["pages"][*i], *i, total).missing);
    let minimum = rows_needed(page);
    let selected = (cursor.selected)().filter(|at| *at < count * 9);
    let index = selected.and_then(|at| position(page, at));
    let names = (0..total)
        .map(|i| {
            let text = words::plain(&words::shown(&form, &format!("/pages/{i}/title")));
            if text.trim().is_empty() {
                format!("Page {}", i + 1)
            } else {
                text
            }
        })
        .collect::<Vec<_>>();
    let tabs = names
        .iter()
        .enumerate()
        .map(|(i, name)| Choice::new(i.to_string(), name))
        .collect::<Vec<_>>();
    let row = {
        let names = names.clone();
        use_callback(move |i: usize| {
            let label = names.get(i).cloned().unwrap_or_default();
            rsx! { span {"Page {i+1} · {label}"} }
        })
    };
    let change = use_callback(move |edit: grid::Edit| {
        if !writable {
            return Err("You can only look at this menu.");
        }
        let mut slots = cells(&body.peek().payload["pages"][p]).to_vec();
        grid::change(&mut slots, "index", |at| json!(at), edit)?;
        body.write()
            .set(&format!("/pages/{p}/slots"), Value::Array(slots));
        Ok(())
    });
    let row_options = (1..=6)
        .map(|n| {
            let mut choice = Choice::new(n.to_string(), n.to_string());
            choice.disabled = n < minimum;
            choice
        })
        .collect::<Vec<_>>();
    let background = format!("{path}/background");
    let inventory = rsx! {
        Grid { key:"{p}", form:form.clone(), lines:lines(&form,page,p,&turns), label:words::plain(&title),
            writable, cursor, change }
    };
    rsx! {
        aside { class:"ce-preview-column k-stack", aria_label:"The chest",
            Tabs { id:"kr-pages", label:"Menu pages", tabs, selected:p.to_string(),
                on_select:move |next:String| if let Ok(i)=next.parse() { which.set(i);cursor.select(None); },
                div { class:"ce-inventory",
                    div { class:"ce-chest",
                        button { class:"ce-chest-title",r#type:"button",aria_label:"Edit page title, {words::plain(&title)}",
                            onclick:move |_| cursor.select(None),
                            {words::drawn(&title)}
                        }
                        {inventory}
                    }
                }
            }
            if let Some(i)=blocked {
                p {role:"alert","Page {i+1} has no room for all its arrows. Free a cell in the last row for each neighbouring page."}
            } else if turns.extra_row {
                p {class:"ui-field-help","Players see an extra row for the page arrows."}
            } else if total>1 {
                p {class:"ui-field-help","Page arrows move to free cells when you add items."}
            }
            if writable {
                div { class:"ui-row",
                    if total<16 {
                        Button { id:"kr-add-page",label:"Add page",icon:Glyph::Plus,variant:ButtonVariant::Quiet,on_press:move |_|adding.set(true) }
                    }
                    if selected.is_some() {
                        Button { id:"kr-edit-page",label:"Title and rows",variant:ButtonVariant::Quiet,on_press:move |_|cursor.select(None) }
                    }
                }
            }
            if adding() && writable {
                Choosing { form:form.clone(),id:"kr-page-item",family:"atoll.item",selected:"",
                    on_close:move |_|adding.set(false),
                    on_choose:{
                        let form=form.clone();
                        move |id:String| {
                            let name=picker::name_of(&form,"atoll.item",&id).unwrap_or_else(||"New item".into());
                            let document=body.peek().payload.clone();
                            let mut pages=document["pages"].as_array().cloned().unwrap_or_default();
                            let next=pages.len();
                            if next>=16 {return;}
                            pages.push(json!({"rows":3,"background":null,"title":words::fresh(&document,&format!("Page {}",next+1)),
                                "slots":[new_slot(&document,13,&id,&name)]}));
                            body.write().set("/pages",Value::Array(pages));
                            which.set(next);
                            cursor.select(None);
                            adding.set(false);
                        }
                    } }
            }
            if cells(page).is_empty() {p {class:"ui-field-help","Choose a cell and add an item to save this page."}}
            openers::Openers { form:form.clone(),id:saved.id,draft:saved.draft,writable,dirty }
        }
        Fields { writable,
            words::LanguageTabs { form:form.clone() }
            if let Some(at)=selected {
                Panel { key:"{p}-{at}",form:form.clone(),cursor,at,name:cell_name(at),filled:index.is_some(),copy:true,change,
                    if let Some(i)=index {
                        EntryPicker { form:form.clone(),path:format!("{path}/slots/{i}/item"),family:"atoll.item",label:"Item" }
                        TextBox { form:form.clone(),path:format!("{path}/slots/{i}/label"),label:"Text",rows:1 }
                        ActionField { form:form.clone(),path:format!("{path}/slots/{i}/action"),label:"When a player clicks it",nothing:"Nothing" }
                    } else {
                        Fill { form:form.clone(),p,at }
                    }
                }
            } else if total>0 {
                rows::Contents { key:"{p}", page:whole }
                TextBox { form:form.clone(),path:title_path,label:"Page title",rows:1 }
                Select { id:"kr-rows",label:"Rows",options:row_options,value:count.to_string(),
                    hint:(minimum>1).then(||"Move the items out of a row before removing it.".to_owned()),
                    on_select:move |next:String|if let Ok(rows)=next.parse::<usize>() && (minimum..=6).contains(&rows) {
                        body.write().set(&format!("/pages/{p}/rows"),json!(rows));
                    } }
            }
            MoreOptions { form:form.clone(),paths:vec![background.clone(),"/locales".into()],
                if total>0 { Background { key:"{p}",form:form.clone(),path:background } }
                if total>1 && writable {
                    Group { title:"Page order",
                        Rows {form:form.clone(),path:"/pages",names,row,least:1,follow:(p,follow)}
                    }
                }
                Languages { form:form.clone() }
            }
        }
    }
}

#[component]
fn Fill(form: Form, p: usize, at: usize) -> Element {
    let mut choosing = use_signal(|| false);
    let mut body = form.body;
    rsx! {
        Button {id:"kr-fill",label:"Choose an item",icon:Glyph::Plus,on_press:move |_|choosing.set(true)}
        if choosing() {
            Choosing {form:form.clone(),id:"kr-fill-item",family:"atoll.item",selected:"",
                on_close:move |_|choosing.set(false),
                on_choose:move |id:String| {
                    let name=picker::name_of(&form,"atoll.item",&id).unwrap_or_else(||"New item".into());
                    let document=body.peek().payload.clone();
                    let page=&document["pages"][p];
                    if position(page,at).is_some() {return;}
                    let mut slots=cells(page).to_vec();
                    slots.push(new_slot(&document,at,&id,&name));
                    body.write().set(&format!("/pages/{p}/slots"),Value::Array(slots));
                    choosing.set(false);
                } }
        }
    }
}

fn bitmaps(font: &Value) -> Vec<String> {
    font["glyphs"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, glyph)| {
            glyph["kind"] == "bitmap" && !name.trim().is_empty() && name.len() <= 128
        })
        .map(|(name, _)| name.clone())
        .collect()
}

#[component]
fn Background(form: Form, path: String) -> Element {
    let mut body = form.body;
    let value = at(&form, &path);
    let font = value["font"].as_str().unwrap_or_default().to_owned();
    picker::use_names(&form, vec![font.clone()]);
    let mut selecting = use_signal(|| false);
    let faces = use_context::<Faces>().0;
    let known = faces.read();
    let source = known.get(&font).map(|face| &face.payload);
    let glyphs = source.map(bitmaps).unwrap_or_default();
    let glyph = value["glyph"].as_str().unwrap_or_default().to_owned();
    let mut options = glyphs
        .iter()
        .map(|key| Choice::new(key, crate::kraken::names::words(key)))
        .collect::<Vec<_>>();
    if !glyphs.contains(&glyph) {
        options.insert(0, Choice::new(&glyph, "Choose a picture"));
    }
    let label =
        picker::name_of(&form, "atoll.font", &font).unwrap_or_else(|| "Choose a font".into());
    rsx! {
        Group { title:"Background picture",
            div {class:"ui-row",
                Button {id:"kr-font",label,on_press:move |_|selecting.set(true)}
                if value.is_object() {
                    Button {label:"Remove picture",variant:ButtonVariant::Quiet,
                        on_press:{let path=path.clone();move |_|body.write().set(&path,Value::Null)} }
                }
            }
            if selecting() {
                Choosing {form:form.clone(),id:"kr-background",family:"atoll.font",selected:font.clone(),
                    on_close:move |_|selecting.set(false),
                    on_choose:{
                        let path=path.clone();
                        move |id:String| {
                            if id != font {
                                let glyph=faces.peek().get(&id).and_then(|face|bitmaps(&face.payload).into_iter().next()).unwrap_or_default();
                                body.write().set(&path,json!({"font":id,"glyph":glyph}));
                            }
                            selecting.set(false);
                        }
                    } }
            }
            if let Some(source)=source {
                if glyphs.is_empty() {
                    p {class:"ui-field-help","This font has no pictures. Choose another font."}
                } else {
                    Select {id:"kr-glyph",label:"Picture",value:glyph.clone(),options,
                        on_select:{let at=format!("{path}/glyph");move |next|body.write().set(&at,Value::String(next))} }
                    if glyphs.contains(&glyph) {
                        span {class:"ce-bitmap", Picture { schema:"atoll.font",payload:json!({"glyphs":{"sample":source["glyphs"][&glyph]}}) } }
                    }
                }
            }
            Problem {form:form.clone(),path}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_uses_its_position_and_every_language_not_the_array_order() {
        let mut doc = super::super::start("atoll.menu", "Games").unwrap();
        doc["locales"]["required"] = json!(["en", "de"]);
        let next = new_slot(&doc, 26, "sword", "<Shop>");
        assert_eq!(next["label"]["packaged"], r"\<Shop\>");
        assert_eq!(
            next["label"]["translations"]["de"],
            next["label"]["packaged"]
        );
        doc["pages"][0]["slots"][0] = next;
        assert_eq!(rows_needed(&doc["pages"][0]), 3);
        assert_eq!(
            name(&doc, "/pages/0/slots/0/label/packaged").as_deref(),
            Some("Page 1, row 3, cell 9")
        );
        doc["pages"][0]["slots"][0]["label"]["packaged"] = json!(" ");
        assert!(
            check(&Definition::default(), &doc).contains_key("/pages/0/slots/0/label/packaged")
        );
    }

    #[test]
    fn navigation_uses_the_corners_then_an_extra_row_when_there_is_room() {
        let mut page = json!({"rows":3,"slots":[{"index":18},{"index":26}]});
        let turns = arrows(&page, 1, 3);
        assert_eq!(turns.previous, Some(19));
        assert_eq!(turns.next, Some(25));
        page["slots"] = json!((18..26).map(|i| json!({"index":i})).collect::<Vec<_>>());
        assert!(arrows(&page, 1, 3).extra_row);
        page["rows"] = json!(6);
        page["slots"] = json!((45..53).map(|i| json!({"index":i})).collect::<Vec<_>>());
        assert!(arrows(&page, 1, 3).missing);
        assert_eq!(arrows(&page, 0, 2).next, Some(53));
        assert!(!arrows(&page, 0, 1).missing);
    }

    #[test]
    fn spacing_glyphs_cannot_be_chosen_as_backgrounds() {
        assert_eq!(
            bitmaps(&json!({"glyphs":{"space":{"kind":"space"},"sky":{"kind":"bitmap"}}})),
            ["sky"]
        );
    }
}
