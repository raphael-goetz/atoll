//! A person of the network: the figure, what they say, where they stand.

mod figure;
mod talk;

use dioxus::prelude::*;
use serde_json::Value;

use super::{Kind, Page, hologram::FAR};
use crate::{
    kraken::editor::{
        Fields,
        controls::{
            ActionField, Amount, Group, Languages, MoreOptions, PlaceList, TextBox, YesNo, at,
            problem, text as words,
        },
        fields::{Definition, Errors},
    },
    library::AssetField,
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.npc",
    page: |page| rsx! { Npc { page } },
    check,
    name,
    shown: &[
        "/name",
        "/skin",
        "/slim",
        "/follow_viewer",
        "/placements",
        "/on_click",
        "/dialogue/*/text",
        "/dialogue/*/choices",
    ],
    more: &["/locales", "/view_range", "/hidden"],
    // The name of a step. Studio makes it, and only answers point to it.
    technical: &["/dialogue/*/id"],
};

fn check(_: &Definition, payload: &Value) -> Errors {
    let mut errors = Errors::new();
    words::check(payload, "/name", true, &mut errors);
    for (at, step) in payload["dialogue"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        words::check(payload, &format!("/dialogue/{at}/text"), false, &mut errors);
        for index in 0..step["choices"].as_array().map_or(0, Vec::len) {
            let path = format!("/dialogue/{at}/choices/{index}/label");
            words::check(payload, &path, true, &mut errors);
        }
    }
    errors
}

fn name(payload: &Value, path: &str) -> Option<String> {
    let parts = path.split('/').skip(1).collect::<Vec<_>>();
    Some(match parts.as_slice() {
        ["name", ..] => "The name".into(),
        ["skin", ..] => "The skin".into(),
        ["placements", ..] => "Where they stand".into(),
        ["on_click", ..] => "What a click does".into(),
        ["dialogue", _, "choices", _, "action", ..] => "What an answer does".into(),
        ["dialogue", _, "choices", ..] => "An answer".into(),
        ["dialogue", at, ..] => talk::step_name(payload, at.parse().ok()?),
        _ => return None,
    })
}

#[component]
fn Npc(page: Page) -> Element {
    let Page { form, writable, .. } = page;
    let mut body = form.body;
    let skin = at(&form, "/skin");
    let slim = at(&form, "/slim") == true;
    let turns = at(&form, "/follow_viewer") == true;
    let title = words::shown(&form, "/name");
    let mut choosing = use_signal(|| false);
    let chosen = skin["hash"].is_string();
    let file = skin["path"].as_str().unwrap_or_default();
    let file = crate::library::file_name(file).to_owned();
    rsx! {
        aside { class:"ce-preview-column k-stack", aria_label:"As players see them",
            div { class:"ce-sky ce-stand",
                button { class:"ce-floating", r#type:"button", aria_label:"Change the name {words::plain(&title)}",
                    onclick:{ let id=form.id("/name"); move |_| crate::maps::focus(&id) },
                    {words::drawn(&title)} }
                figure::Figure { skin:skin.clone(), slim }
            }
        }
        Fields { writable,
            words::LanguageTabs { form:form.clone() }
            TextBox { form:form.clone(), path:"/name", label:"Name", rows:1 }
            if chosen && !choosing() {
                div { class:"ui-row ce-between",
                    span { "Skin: {file}" }
                    div { class:"ui-row",
                        atoll_ui::Button { id:"kr-skin-change", label:"Change", size:atoll_ui::ControlSize::Small, on_press:move |_|choosing.set(true) }
                        atoll_ui::Button { label:"Take off", size:atoll_ui::ControlSize::Small, variant:atoll_ui::ButtonVariant::Quiet,
                            on_press:move |_| body.write().set("/skin",Value::Null) }
                    }
                }
            } else {
                AssetField { id:form.id("/skin"), label:"Skin", field:"/skin", value:skin, error:problem(&form,"/skin"),
                    on_select:move |file| { choosing.set(false); body.write().set("/skin",file); } }
            }
            if chosen { YesNo { form:form.clone(), path:"/slim", label:"Slim arms" } }
            PlaceList { form:form.clone(), path:"/placements", label:"Where they stand", facing:!turns }
            YesNo { form:form.clone(), path:"/follow_viewer", label:"Turns to whoever is near" }
            ActionField { form:form.clone(), path:"/on_click", label:"When a player clicks them", nothing:"They talk" }
            MoreOptions { form:form.clone(), paths:KIND.more.iter().map(|path|(*path).to_owned()).collect::<Vec<_>>(),
                Group { title:"Who sees them",
                    Amount { form:form.clone(), path:"/view_range", label:"Players see them", unit:"blocks", usual:48., steps:FAR.to_vec() }
                    YesNo { form:form.clone(), path:"/hidden", label:"Only when a game shows them" }
                }
                Languages { form:form.clone() }
            }
        }
        fieldset { class:"k-form-root ce-talk-column", disabled:!writable, aria_label:"What they say",
            talk::Talk { form:form.clone() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_problem_is_named_by_what_the_page_calls_it() {
        let mut npc = super::super::start("atoll.npc", "Guide").unwrap();
        assert!(check(&Definition::default(), &npc).is_empty());
        npc["dialogue"][0]["text"]["packaged"] = json!("");
        npc["name"]["packaged"] =
            json!("A name that is far too wide for the plate over their head in the game");
        let errors = check(&Definition::default(), &npc);
        let names = errors
            .keys()
            .map(|path| name(&npc, path).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, ["What they say first", "The name"]);
    }
}
