//! Rewards describe an ordered list. No game host pays out these grants.
//! Only item stacks and blocks refer to other content. The other names
//! are game-local keys, with permissions limited to the player namespace.
use atoll_ui::{Button, ButtonVariant, Glyph, Icon, TextField, format_number};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    Kind, Page,
    grid::IconFor,
    stack::{Block, Stack},
};
use crate::kraken::{
    editor::{
        Fields,
        controls::{
            Amount, MoreOptions, Rows, at,
            picker::{self, Choosing},
            problem,
        },
        fields::{Definition, Errors, Form},
    },
    explorer::Sources,
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.reward",
    page: |page| rsx! {Reward {page}},
    check,
    name,
    shown: &[
        "/grants/*/kind",
        "/grants/*/item",
        "/grants/*/quantity",
        "/grants/*/currency",
        "/grants/*/amount",
        "/grants/*/permission",
        "/grants/*/duration_seconds",
        "/grants/*/cosmetic",
    ],
    more: &["/grants/*/places"],
    technical: &[],
};

pub(super) fn coins() -> Value {
    json!({"kind":"currency","currency":"game:coins","amount":1})
}

fn title(kind: &str) -> &'static str {
    match kind {
        "item" => "Item",
        "currency" => "Currency",
        "permission" => "Player permission",
        "cosmetic" => "Cosmetic",
        _ => "Reward",
    }
}

fn name(doc: &Value, path: &str) -> Option<String> {
    let parts = path.split('/').skip(1).collect::<Vec<_>>();
    match parts.as_slice() {
        ["grants"] => Some("At least one thing for the player".into()),
        ["grants", i, field, ..] => {
            let i = i.parse::<usize>().ok()?;
            let label = match *field {
                "quantity" => "Item quantity",
                "amount" => "Amount of currency",
                "duration_seconds" => "How long the permission lasts",
                "places" => "Block to place",
                _ => title(doc["grants"][i]["kind"].as_str()?),
            };
            Some(format!("{label} in position {}", i + 1))
        }
        _ => None,
    }
}

fn check(_: &Definition, doc: &Value) -> Errors {
    let mut errors = Errors::new();
    for (i, row) in grants(doc).iter().enumerate() {
        let Some(kind @ ("currency" | "cosmetic" | "permission")) = row["kind"].as_str() else {
            continue;
        };
        let key = row[kind].as_str().unwrap_or_default();
        let problem = if key.len() > 128 {
            Some("Use a shorter name.")
        } else if key.parse::<atoll_content::Key>().is_err() {
            Some("Use a name with letters A to Z, numbers, spaces, dots or hyphens.")
        } else if kind == "permission" && !key.starts_with("player:") {
            Some("Give this player permission a new name.")
        } else {
            None
        };
        if let Some(message) = problem {
            errors.insert(format!("/grants/{i}/{kind}"), message.into());
        }
    }
    errors
}

fn grants(doc: &Value) -> &[Value] {
    doc["grants"].as_array().map_or(&[], Vec::as_slice)
}

fn short(key: &str) -> String {
    key.rsplit([':', '/'])
        .next()
        .unwrap_or_default()
        .replace('_', " ")
}

/// Editing the name of an imported reward must not change its game or
/// parent folder. A permission can never name a staff capability.
fn renamed(kind: &str, key: &str, name: &str) -> String {
    let (namespace, path) = key.split_once(':').unwrap_or(("game", ""));
    let namespace = if kind == "permission" {
        "player"
    } else {
        namespace
    };
    let parent = path.rfind('/').map_or("", |i| &path[..=i]);
    let leaf = name
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '/', ':'], "_");
    format!("{namespace}:{parent}{leaf}")
}

fn lifetime(seconds: u64) -> String {
    for (size, unit) in [
        (86400, "day"),
        (3600, "hour"),
        (60, "minute"),
        (1, "second"),
    ] {
        if seconds > 0 && seconds.is_multiple_of(size) {
            let n = seconds / size;
            let plural = if n == 1 { "" } else { "s" };
            return format!("{} {unit}{plural}", format_number(n));
        }
    }
    "choose a time".into()
}

fn summary(form: &Form, row: &Value) -> String {
    let kind = row["kind"].as_str().unwrap_or_default();
    let name = short(row[kind].as_str().unwrap_or_default());
    match kind {
        "item" => {
            let item = row["item"]
                .as_str()
                .and_then(|id| picker::name_of(form, "atoll.item", id))
                .unwrap_or_else(|| "Choose an item".into());
            let quantity = row["quantity"].as_u64().unwrap_or(1);
            format!("{item} × {quantity}")
        }
        "currency" => format!(
            "{name} × {}",
            format_number(row["amount"].as_u64().unwrap_or_default())
        ),
        "permission" => format!(
            "{name} · {}",
            lifetime(row["duration_seconds"].as_u64().unwrap_or_default())
        ),
        "cosmetic" => name,
        _ => "Check this reward".into(),
    }
}

#[component]
fn LocalName(form: Form, path: String, kind: String) -> Element {
    let mut body = form.body;
    let key = at(&form, &path).as_str().unwrap_or_default().to_owned();
    // Keep the author's spelling and trailing spaces while typing. Undo
    // and a different selection still take their value from the document.
    let mut typed = use_signal(|| None::<(String, String)>);
    let value = typed()
        .filter(|(stored, _)| stored == &key)
        .map_or_else(|| short(&key), |(_, value)| value);
    let label = format!("{} name", title(&kind));
    rsx! {
        TextField {id:form.id(&path),label,value,error:problem(&form,&path),
            on_edit:move |value:String| {
                let next=renamed(&kind,&key,&value);
                typed.set(Some((next.clone(),value)));
                body.write().set(&path,Value::String(next));
            } }
    }
}

#[component]
fn Grant(form: Form, i: usize, kind: String) -> Element {
    let mut body = form.body;
    let path = format!("/grants/{i}");
    rsx! {
        h3 { {title(&kind)} }
        if kind=="item" {
            Stack {form:form.clone(),path:path.clone(),on_choose:move |id| {
                body.write().set(&format!("/grants/{i}/item"),Value::String(id));
            } }
            MoreOptions {form:form.clone(),paths:vec![format!("{path}/places")],
                Block {form:form.clone(),path:format!("{path}/places")}
            }
        } else if matches!(kind.as_str(),"permission"|"cosmetic"|"currency") {
            LocalName {form:form.clone(),path:format!("{path}/{kind}"),kind:kind.clone()}
            if kind=="currency" {
                Amount {form:form.clone(),path:format!("{path}/amount"),label:"Amount",unit:"units",hint:"Use 1 to 1,000,000 of the smallest unit."}
            } else if kind=="permission" {
                Amount {form:form.clone(),path:format!("{path}/duration_seconds"),label:"How long it lasts",unit:"seconds",
                    steps:vec![("1 hour",3600.),("1 day",86400.),("7 days",604800.)],hint:"Use 1 second to 365 days. This permission only affects the game."}
            }
        }
    }
}

#[component]
fn Reward(page: Page) -> Element {
    let Page {
        form,
        payload,
        writable,
        saved,
        ..
    } = page;
    let mut body = form.body;
    let mut selected = use_signal(|| 0_usize);
    let mut choosing = use_signal(|| false);
    let rows = grants(&payload);
    picker::use_names(
        &form,
        rows.iter()
            .filter_map(|row| row["item"].as_str().map(str::to_owned))
            .collect(),
    );
    let names = rows
        .iter()
        .map(|row| summary(&form, row))
        .collect::<Vec<_>>();
    let current = selected().min(rows.len().saturating_sub(1));
    let last_after_removal = rows.len().saturating_sub(2);
    let follow = use_callback(move |next: Option<usize>| {
        selected.set(next.unwrap_or_else(|| current.min(last_after_removal)));
    });
    let row = {
        let names = names.clone();
        let rows = rows.to_vec();
        use_callback(move |i: usize| {
            let Some(row) = rows.get(i) else {
                return rsx! {};
            };
            let text = names.get(i).cloned().unwrap_or_default();
            let kind = row["kind"].as_str().unwrap_or_default();
            let symbol = match kind {
                "currency" => Glyph::Circle,
                "permission" => Glyph::Shield,
                "cosmetic" => Glyph::Sun,
                _ => Glyph::Box,
            };
            rsx! {
                button {id:"kr-reward-{i}",class:"ce-choice",r#type:"button",aria_pressed:(selected()==i).to_string(),
                    onclick:move |_|selected.set(i),
                    span {class:"ce-look",aria_hidden:"true",
                        if let Some(item)=row["item"].as_str() {IconFor {item:item.to_owned()}}
                        else {Icon {glyph:symbol,size:20}}
                    }
                    span { strong { {title(kind)} } br {} "{text}" }
                }
            }
        })
    };
    let add = use_callback(move |grant: Value| {
        let mut rows = grants(&body.peek().payload).to_vec();
        if writable && rows.len() < 64 {
            selected.set(rows.len());
            rows.push(grant);
            body.write().set("/grants", Value::Array(rows));
        }
    });
    rsx! {
        aside {class:"ce-preview-column k-stack",aria_label:"Reward contents",
            h3 {"What players get"}
            p {class:"ui-field-help","Only currency is paid out so far. A reward that also holds items, permissions or cosmetics gives nothing yet."}
            if rows.is_empty() {
                p {"Add at least one thing to save this reward."}
            } else if writable {
                Rows {form:form.clone(),path:"/grants",names,row,follow:(current,follow)}
            } else {
                for i in 0..rows.len() { {row.call(i)} }
            }
            if writable && rows.len()<64 {
                div {class:"ui-row",
                    Button {id:"kr-add-item",label:"Add item",icon:Glyph::Plus,variant:ButtonVariant::Quiet,on_press:move |_|choosing.set(true)}
                    Button {id:"kr-add-currency",label:"Add currency",icon:Glyph::Plus,variant:ButtonVariant::Quiet,on_press:move |_|add.call(coins())}
                    Button {id:"kr-add-permission",label:"Add permission",icon:Glyph::Plus,variant:ButtonVariant::Quiet,
                        on_press:move |_|add.call(json!({"kind":"permission","permission":"player:bonus","duration_seconds":86400}))}
                    Button {id:"kr-add-cosmetic",label:"Add cosmetic",icon:Glyph::Plus,variant:ButtonVariant::Quiet,
                        on_press:move |_|add.call(json!({"kind":"cosmetic","cosmetic":"game:trail"}))}
                }
                if choosing() {
                    Choosing {form:form.clone(),id:"kr-reward-item",family:"atoll.item",selected:"",
                        on_close:move |_|choosing.set(false),
                        on_choose:move |id:String| {
                            choosing.set(false);
                            add.call(json!({"kind":"item","item":id,"quantity":1,"places":null}));
                        } }
                }
            }
            Sources {id:saved.id,family:"atoll.reward",heading:"Where this reward is used"}
        }
        Fields {writable,
            if let Some(kind)=rows.get(current).and_then(|row|row["kind"].as_str()) {
                Grant {key:"{current}-{kind}",form:form.clone(),i:current,kind:kind.to_owned()}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_one_name_preserves_its_game_and_folder() {
        let cosmetic = renamed("cosmetic", "arena:trail/gold", "Sky Blue");
        assert_eq!(cosmetic, "arena:trail/sky_blue");
        assert_eq!(short(&cosmetic), "sky blue");
        assert_eq!(
            renamed("currency", "arena:tokens", "Silver"),
            "arena:silver"
        );
        assert_eq!(
            renamed("permission", "staff:arena/play", "Podium"),
            "player:arena/podium"
        );
    }

    #[test]
    fn the_host_only_accepts_named_player_permissions_and_bounded_keys() {
        let mut doc = json!({"grants":[
            {"kind":"permission","permission":"staff:edit","duration_seconds":1},
            {"kind":"cosmetic","cosmetic":"game:"},
            {"kind":"currency","currency":format!("game:{}","a".repeat(124)),"amount":1}
        ]});
        let def = Definition::default();
        let errors = check(&def, &doc);
        assert!(errors.contains_key("/grants/0/permission"));
        assert!(errors.contains_key("/grants/1/cosmetic"));
        assert!(errors.contains_key("/grants/2/currency"));
        doc["grants"][0]["permission"] = json!("player:arena/pass");
        doc["grants"][1]["cosmetic"] = json!("game:sky");
        doc["grants"][2]["currency"] = json!(format!("game:{}", "a".repeat(123)));
        assert!(check(&def, &doc).is_empty());
    }

    #[test]
    fn permission_times_in_the_list_never_round_off_seconds() {
        assert_eq!(lifetime(86400), "1 day");
        assert_eq!(lifetime(7200), "2 hours");
        assert_eq!(lifetime(61), "61 seconds");
    }
}
