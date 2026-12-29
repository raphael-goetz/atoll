//! A display is one line on a game surface. An element moves as a group.
//! Only individual pictures can leave the line vertically.

mod stage;

use atoll_content::{Hud, Severity};
use atoll_ui::{Button, ButtonVariant, Choice, Select, TextField};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Kind, Page};
use crate::kraken::{
    editor::{
        Fields,
        controls::{
            Amount, Faces, Languages, MoreOptions, Problem, Rows, TextBox, at, picker::EntryPicker,
            problem, text as words,
        },
        fields::{Definition, Errors, Form},
    },
    names::words as title,
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.hud",
    page: |page| rsx! { DisplayEditor {page} },
    check,
    name,
    shown: &["/surface", "/duration_ticks", "/layers", "/elements"],
    more: &["/width"],
    technical: &[],
};

/// Both the preview and the save check need every sign in a group or layer.
fn references(item: &Value) -> Vec<(String, &Value)> {
    let mut refs = Vec::new();
    if let Some(glyph) = item.get("glyph") {
        refs.push(("/glyph".to_owned(), glyph));
    }
    for (i, part) in item["parts"].as_array().into_iter().flatten().enumerate() {
        for field in ["glyph", "filled", "empty"] {
            if let Some(glyph) = part.get(field) {
                refs.push((format!("/parts/{i}/{field}"), glyph));
            }
        }
    }
    refs
}

fn check(_: &Definition, value: &Value) -> Errors {
    let mut errors = Errors::new();
    // The host resolves signs at publication. Keep the choice local until
    // the new font has a sign, even when the font itself already exists.
    for list in ["layers", "elements"] {
        for (i, item) in value[list].as_array().into_iter().flatten().enumerate() {
            for (suffix, reference) in references(item) {
                if reference["font"].as_str().is_some_and(|s| !s.is_empty())
                    && reference["glyph"]
                        .as_str()
                        .is_none_or(|s| s.trim().is_empty())
                {
                    errors.insert(
                        format!("/{list}/{i}{suffix}/glyph"),
                        "Choose a sign from this font.".to_owned(),
                    );
                }
            }
        }
    }
    let Ok(hud) = serde_json::from_value::<Hud>(value.clone()) else {
        // A cleared fixed number is neither a binding nor the number zero.
        for (i, element) in value["elements"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            for (j, part) in element["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                for field in ["value", "maximum"] {
                    if part.get(field).is_some_and(Value::is_null) {
                        errors.insert(
                            format!("/elements/{i}/parts/{j}/{field}"),
                            "Enter a whole number.".into(),
                        );
                    }
                }
            }
        }
        return errors;
    };
    errors.extend(
        hud.analyze()
            .1
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| (d.path, d.message)),
    );
    errors
}

fn label(part: &Value) -> String {
    match part["kind"].as_str() {
        Some("text") => words::plain(part["packaged"].as_str().unwrap_or_default())
            .chars()
            .take(36)
            .collect(),
        Some("space") => "Space".into(),
        Some("bar") => "Bar".into(),
        Some("number") => part["value"]
            .as_str()
            .map_or_else(|| "Number".into(), words::insert_name),
        _ => part["glyph"]["glyph"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map_or_else(|| "Picture".into(), title),
    }
}

fn name(doc: &Value, path: &str) -> Option<String> {
    let mut segments = path.split('/').skip(1);
    let list = segments.next()?;
    let i = segments.next()?.parse::<usize>().ok()?;
    let item = doc.get(list)?.get(i)?;
    let first = if list == "layers" {
        item
    } else {
        &item["parts"][0]
    };
    Some(format!("{} · {}", i + 1, label(first)))
}

fn items(doc: &Value) -> Vec<Choice> {
    ["layers", "elements"]
        .into_iter()
        .flat_map(|list| {
            (0..doc[list].as_array().map_or(0, Vec::len)).map(move |i| {
                let path = format!("/{list}/{i}");
                Choice::new(path.clone(), name(doc, &path).unwrap_or_default())
            })
        })
        .collect()
}

const TYPES: &[(&str, &str)] = &[
    ("text", "Text"),
    ("icon", "Picture"),
    ("number", "Number"),
    ("bar", "Bar"),
    ("space", "Space"),
];

fn part(doc: &Value, kind: &str) -> Value {
    let glyph = json!({"font":"","glyph":""});
    match kind {
        "icon" => json!({"kind":"icon","glyph":glyph,"y":0}),
        "number" => json!({"kind":"number","value":12}),
        "space" => json!({"kind":"space","advance":3}),
        "bar" => {
            json!({"kind":"bar","filled":glyph,"empty":glyph,"segments":10,"value":6,"maximum":10})
        }
        _ => {
            let mut line = words::fresh(doc, "Text");
            line["kind"] = json!("text");
            line
        }
    }
}

#[component]
fn Add(form: Form, mut picked: Signal<String>, group: Option<String>) -> Element {
    let mut body = form.body;
    let adding = group.is_some();
    let mut options = vec![Choice::new("", "Choose what to add")];
    options.extend(
        TYPES
            .iter()
            .filter(|(kind, _)| adding || *kind != "space")
            .map(|(kind, name)| Choice::new(*kind, *name)),
    );
    if !adding {
        options.push(Choice::new("layer", "Background picture"));
    }
    rsx! {
        Select {id:if adding {"kr-hud-append"} else {"kr-hud-add"},
            label:if adding {"Add to this group"} else {"Add to the screen"},options,value:"",
            on_select:move |kind:String|{
                if kind.is_empty(){return}
                let doc=body.peek().payload.clone();
                let (path,value)=if let Some(group)=&group{
                    (format!("{group}/parts"),part(&doc,&kind))
                }else if kind=="layer" {
                    ("/layers".to_owned(),json!({"glyph":{"font":"","glyph":""},"x":0,"y":0}))
                }else{
                    ("/elements".to_owned(),json!({"anchor":"left","x":0,"parts":[part(&doc,&kind)]}))
                };
                let mut rows=doc.pointer(&path).and_then(Value::as_array).cloned().unwrap_or_default();
                if !adding {picked.set(format!("{path}/{}",rows.len()));}
                rows.push(value);
                body.write().set(&path,Value::Array(rows));
            }}
    }
}

#[component]
fn Symbol(form: Form, path: String, label: String, #[props(default)] bitmap: bool) -> Element {
    let mut body = form.body;
    let faces = use_context::<Faces>().0;
    let value = at(&form, &path);
    let font = value["font"].as_str().unwrap_or_default();
    let before = font.to_owned();
    let glyph = value["glyph"].as_str().unwrap_or_default();
    let field = format!("{path}/glyph");
    let mut options = vec![Choice::new("", "Choose a sign")];
    let known = faces.read();
    let found = known.get(font);
    if let Some(face) = found {
        for (key, def) in face.payload["glyphs"].as_object().into_iter().flatten() {
            if !bitmap || def["kind"] == "bitmap" {
                options.push(Choice::new(key, key));
            }
        }
    }
    let missing =
        !glyph.is_empty() && found.is_some() && !options.iter().skip(1).any(|c| c.id == glyph);
    rsx! {
        div {class:"kr-stack",
            EntryPicker {form:form.clone(),path:format!("{path}/font"),family:"atoll.font",label:format!("{label} font"),
                on_select:move |next:String| {
                    if before!=next{
                        body.write().set(&path,json!({"font":next,"glyph":""}));
                    }
                }}
            if !font.is_empty() {
                Select {id:form.id(&field),label,value:if missing {String::new()}else{glyph.to_owned()},options,
                    error:if missing {Some("Choose a sign in this font.".to_owned())}else{problem(&form,&field)},
                    on_select:move |s:String|body.write().set(&field,json!(s))}
            }
        }
    }
}

#[component]
fn Number(form: Form, path: String, label: String) -> Element {
    let mut body = form.body;
    let value = at(&form, &path);
    let id = form.id(&path);
    let bound = value.is_string();
    rsx! {
        div {class:"kr-stack",
            Select {id:"{id}-source",label:"Where {label} comes from",value:if bound {"game"} else {"fixed"},
                options:vec![Choice::new("fixed","A fixed number"),Choice::new("game","A value from the game")],
                on_select:{
                    let path=path.clone();
                    move |s:String|body.write().set(&path,if s=="game" {json!("coins")} else {json!(1)})
                }}
            if bound{
                TextField {id,label:format!("Game value for {label}"),hint:"Use the name your game supplies, such as coins.",
                    value:value.as_str().unwrap_or_default().to_owned(),error:problem(&form,&path),
                    on_edit:move |s:String|body.write().set(&path,json!(s))}
            } else {
                TextField {id,label,kind:atoll_ui::TextKind::Number,error:problem(&form,&path),
                    value:value.as_i64().map(|n|n.to_string()).unwrap_or_default(),
                    on_edit:move |s:String|body.write().set(&path,json!(s.parse::<i64>().ok()))}
            }
        }
    }
}

#[component]
fn Part(form: Form, path: String) -> Element {
    let value = at(&form, &path);
    rsx! {
        div {class:"kr-stack",
            match value["kind"].as_str(){
                Some("text")=>rsx!{TextBox {form,path,label:"Text",rows:1}},
                Some("icon")=>rsx!{
                    Symbol {form:form.clone(),path:format!("{path}/glyph"),label:"Picture"}
                    Amount {form,path:format!("{path}/y"),label:"Down",usual:0.,unit:"px"}
                },
                Some("space")=>rsx!{Amount {form,path:format!("{path}/advance"),label:"Space",unit:"px",hint:"Use a negative number to go back."}},
                Some("number")=>rsx!{Number {form,path:format!("{path}/value"),label:"Number"}},
                Some("bar")=>rsx!{
                    Symbol {form:form.clone(),path:format!("{path}/filled"),label:"Full cell",bitmap:true}
                    Symbol {form:form.clone(),path:format!("{path}/empty"),label:"Empty cell",bitmap:true}
                    Amount {form:form.clone(),path:format!("{path}/segments"),label:"Cells"}
                    Number {form:form.clone(),path:format!("{path}/value"),label:"Amount"}
                    Number {form,path:format!("{path}/maximum"),label:"Maximum"}
                },
                _=>rsx!{p {"Choose a type in technical details."}},
            }
        }
    }
}

#[component]
fn Selected(
    form: Form,
    path: String,
    picked: Signal<String>,
    removable: bool,
    room: bool,
) -> Element {
    let mut body = form.body;
    let layer = path.starts_with("/layers/");
    let value = at(&form, &path);
    let anchor = format!("{path}/anchor");
    let parts = format!("{path}/parts");
    let row = {
        let parts = parts.clone();
        let form = form.clone();
        use_callback(
            move |index: usize| rsx! {Part {form:form.clone(),path:format!("{parts}/{index}")}},
        )
    };
    rsx! {
        section {class:"kr-stack",aria_label:"Selected element",
            if !layer {
                Select {id:form.id(&anchor),label:"Align with",value:value["anchor"].as_str().unwrap_or("left").to_owned(),
                    options:vec![Choice::new("left","Left edge"),Choice::new("center","Centre"),Choice::new("right","Right edge")],
                    on_select:move |s:String|body.write().set(&anchor,json!(s))}
            }
            div {class:"k-grid",
                Amount {form:form.clone(),path:format!("{path}/x"),label:"Right",unit:"px",usual:0.,hint:"Use a negative number to move left."}
                if layer {Amount {form:form.clone(),path:format!("{path}/y"),label:"Down",unit:"px"}}
            }
            if layer {
                Symbol {form:form.clone(),path:format!("{path}/glyph"),label:"Picture"}
            }else{
                Rows {form:form.clone(),path:parts,names:value["parts"].as_array().into_iter().flatten().map(label).collect::<Vec<_>>(),row,least:1}
                if room {Add {form:form.clone(),picked,group:path.clone()}}
            }
            if removable {
                Button {id:"kr-hud-remove",label:"Remove from screen",variant:ButtonVariant::Quiet,
                    on_press:move |_|{
                        if let Some((list,index))=path.rsplit_once('/')
                            && let Ok(i)=index.parse::<usize>()
                            && let Some(mut rows)=at(&form,list).as_array().cloned()
                            && i<rows.len(){
                            rows.remove(i);
                            body.write().set(list,Value::Array(rows));
                        }
                    }}
            }
        }
    }
}

#[component]
fn DisplayEditor(page: Page) -> Element {
    let form = page.form;
    let mut body = form.body;
    let writable = page.writable;
    let mut picked = use_signal(String::new);
    let doc = &page.payload;
    let options = items(doc);
    let active = options
        .iter()
        .find(|c| c.id == picked())
        .or_else(|| options.first())
        .map(|c| c.id.clone())
        .unwrap_or_default();
    let surface = doc["surface"].as_str().unwrap_or("action_bar");
    let count = doc["layers"].as_array().map_or(0, Vec::len)
        + doc["elements"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| e["parts"].as_array().map_or(0, Vec::len))
            .sum::<usize>();
    let room = count < 256;
    let removable = options.len() > 1;
    rsx! {
        aside {class:"ce-preview-column k-stack",
            words::LanguageTabs {form:form.clone()}
            stage::Screen {form:form.clone(),id:page.saved.id,picked,active:active.clone(),writable}
            p {id:"kr-hud-help",class:"ui-field-help","Example values on a 16∶9 screen. Drag a group or use the arrow keys. Text stays on its line. Pictures can also move up and down."}
            Fields {writable,
                if !active.is_empty(){
                    Select {id:"kr-hud-selected",label:"On the screen",value:active.clone(),options,
                        on_select:move |s|picked.set(s)}
                }
                if room { Add {form:form.clone(),picked} }
                Problem {form:form.clone(),path:"/elements"}
                Problem {form:form.clone(),path:"/layers"}
            }
        }
        Fields {writable,
            Select {id:form.id("/surface"),label:"Where it appears",value:surface.to_owned(),
                options:vec![Choice::new("action_bar","Above the hotbar"),Choice::new("boss_bar","Top of the screen"),
                    Choice::new("title","Title"),Choice::new("subtitle","Subtitle"),Choice::new("sidebar","Sidebar row"),Choice::new("notice","Temporary notice")],
                on_select:move |s:String|{
                    let mut doc=body.peek().payload.clone();
                    doc["surface"]=json!(s);
                    if s=="notice" {doc["duration_ticks"]=json!(60);}
                    else if let Some(map)=doc.as_object_mut() {map.remove("duration_ticks");}
                    body.write().set("",doc);
                }}
            if surface=="notice" {
                Amount {form:form.clone(),path:"/duration_ticks",label:"How long it stays",unit:"ticks",hint:"20 ticks take about one second."}
            }
            if !active.is_empty(){
                Selected {key:"{active}",form:form.clone(),path:active.clone(),picked,removable,room}
            }
            MoreOptions {form:form.clone(),paths:vec!["/width".to_owned()],
                Amount {form:form.clone(),path:"/width",label:"Line width",unit:"px",usual:182.}
                Languages {form}
            }
        }
    }
}
