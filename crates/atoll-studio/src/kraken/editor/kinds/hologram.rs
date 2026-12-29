//! Lines that float in the world.

use atoll_content::rich_text::Template;
use atoll_ui::Switch;
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Kind, Page};
use crate::kraken::editor::{
    Fields,
    controls::{
        ActionField, Amount, Atlas, Group, Languages, MoreOptions, PlaceList, Rows, Step, TextBox,
        YesNo, action::ServerField, text as words,
    },
    fields::{Definition, Errors},
    settle,
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.hologram",
    page: |page| rsx! { Hologram { page } },
    check,
    name,
    shown: &["/lines", "/placements", "/on_click", "/destination"],
    more: &[
        "/locales",
        "/line_width",
        "/view_range",
        "/hidden",
        "/follow_viewer",
    ],
    technical: &[],
};

/// How far away somebody still sees a figure or a line.
pub(super) const FAR: [Step; 3] = [
    ("Close by only", 16.),
    ("At a normal distance", 48.),
    ("From far away", 96.),
];

const COUNT: &str = "<destination_online:int>";

fn check(_: &Definition, payload: &Value) -> Errors {
    let mut errors = Errors::new();
    words::check(payload, "/lines", false, &mut errors);
    words::check(payload, "/destination/empty", false, &mut errors);
    errors
}

fn name(_: &Value, path: &str) -> Option<String> {
    let mut parts = path.split('/').skip(1);
    Some(match parts.next()? {
        "lines" => match parts.next().and_then(|at| at.parse::<usize>().ok()) {
            Some(index) => format!("Line {}", index + 1),
            None => "The lines".into(),
        },
        "on_click" => "What a click does".into(),
        "placements" => "Where it stands".into(),
        "destination" => "Whose players to count".into(),
        _ => return None,
    })
}

fn counts(line: &Value) -> bool {
    line["packaged"]
        .as_str()
        .into_iter()
        .chain(
            line["translations"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(_, words)| words.as_str()),
        )
        .any(|words| {
            Template::parse(words).is_ok_and(|template| {
                template
                    .placeholders()
                    .any(|(name, _)| name == "destination_online")
            })
        })
}

fn count_line(document: &Value) -> Value {
    words::fresh(document, &format!("{COUNT} playing"))
}

fn custom_count(document: &Value) -> bool {
    let automatic = count_line(document);
    document["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|line| line != &automatic && counts(line))
}

/// Show how many play somewhere, or stop. The number needs a place to count
/// and a line to stand in, so both come and go together.
fn counting(document: &Value, on: bool, first: Option<&str>) -> Value {
    if !on && custom_count(document) {
        return document.clone();
    }
    let mut next = document.clone();
    if on {
        let click = &document["on_click"];
        let mut target =
            json!({"network":"","route":"","empty":words::fresh(document,"Nobody is playing")});
        if click["kind"] == "transfer" {
            // Count where a click leads to.
            target["network"] = click["network"].clone();
            target["route"] = click["route"].clone();
        } else if let Some(first) = first {
            for (field, value) in settle::server(first) {
                target[field] = value;
            }
        }
        next["destination"] = target;
        if let Some(lines) = next["lines"].as_array_mut()
            && !lines.iter().any(counts)
            && lines.len() < 16
        {
            lines.push(count_line(document));
        }
    } else {
        if let Some(fields) = next.as_object_mut() {
            fields.remove("destination");
        }
        if let Some(lines) = next["lines"].as_array_mut() {
            let automatic = count_line(document);
            lines.retain(|line| line != &automatic);
            if lines.is_empty() {
                lines.push(words::fresh(document, "New line"));
            }
        }
    }
    next
}

#[component]
fn Hologram(page: Page) -> Element {
    let Page { form, writable, .. } = page;
    let mut body = form.body;
    let atlas = use_context::<Atlas>();
    let document = body.read().payload.clone();
    let lines = document["lines"].as_array().cloned().unwrap_or_default();
    let names = (0..lines.len())
        .map(|index| format!("Line {}", index + 1))
        .collect::<Vec<_>>();
    let shown = (0..lines.len())
        .map(|index| (index, words::shown(&form, &format!("/lines/{index}"))))
        .collect::<Vec<_>>();
    let counted = document["destination"].is_object();
    let blocked = counted && custom_count(&document);
    let row = {
        let form = form.clone();
        use_callback(move |index: usize| {
            rsx! { TextBox { form:form.clone(), path:format!("/lines/{index}"), label:format!("Line {}",index+1), rows:1 } }
        })
    };
    rsx! {
        aside { class:"ce-preview-column k-stack", aria_label:"As players see it",
            div { class:"ce-sky",
                for (index,line) in shown {
                    button { key:"{index}", class:"ce-floating", r#type:"button", aria_label:"Change line {index+1}: {words::plain(&line)}",
                        onclick:{ let id=form.id(&format!("/lines/{index}")); move |_| crate::maps::focus(&id) },
                        {words::drawn(&line)} }
                }
            }
        }
        Fields { writable,
            words::LanguageTabs { form:form.clone() }
            section { class:"kr-stack", aria_label:"Lines",
                h4 { "Lines" }
                Rows { form:form.clone(), path:"/lines", names, row, least:1, most:16, add:"Add a line", fresh:words::fresh(&document,"New line") }
            }
            PlaceList { form:form.clone(), path:"/placements", label:"Where it stands", facing:document["follow_viewer"]==false, lift:2. }
            ActionField { form:form.clone(), path:"/on_click", label:"When a player clicks it", nothing:"Nothing" }
            Switch { id:"kr-counting", label:"Show how many are playing", checked:counted,
                disabled:blocked,
                hint:blocked.then(|| "Remove the player count from custom lines and translations first.".to_owned()),
                on_toggle:move |on| {
                    let world = atlas.read();
                    let next = counting(&body.peek().payload,on,world.servers.first().map(|server|server.id.as_str()));
                    body.write().set("",next);
                } }
            if counted {
                ServerField { form:form.clone(), path:"/destination", label:"Count the players of" }
                TextBox { form:form.clone(), path:"/destination/empty", label:"Last line when nobody is there", rows:1 }
            }
            MoreOptions { form:form.clone(), paths:KIND.more.iter().map(|path|(*path).to_owned()).collect::<Vec<_>>(),
                Group { title:"Who sees it",
                    Amount { form:form.clone(), path:"/view_range", label:"Players see it", unit:"blocks", usual:48., steps:FAR.to_vec() }
                    YesNo { form:form.clone(), path:"/hidden", label:"Only when a game shows it" }
                }
                Group { title:"Look",
                    YesNo { form:form.clone(), path:"/follow_viewer", label:"Turns to whoever looks at it", usual:true }
                    Amount { form:form.clone(), path:"/line_width", label:"Start a new line", unit:"pixels", usual:200.,
                        steps:vec![("After a few words",120.),("After a sentence",200.),("Almost never",1024.)] }
                }
                Languages { form:form.clone() }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::text, *};

    #[test]
    fn the_number_of_players_comes_with_its_line_and_leaves_with_it() {
        let start = super::super::start("atoll.hologram", "Lobby").unwrap();
        let on = counting(&start, true, Some("grp_1"));
        assert_eq!(
            settle::wished_server(&on["destination"]["network"]),
            Some("grp_1")
        );
        assert_eq!(on["lines"].as_array().unwrap().len(), 2);
        assert!(counts(&on["lines"][1]));
        assert_eq!(counting(&on, false, None), start);
        let mut clicked = start;
        clicked["on_click"] = json!({"kind":"transfer","network":"cnt_1","route":"arena"});
        let on = counting(&clicked, true, Some("grp_1"));
        assert_eq!(on["destination"]["route"], "arena");
    }

    #[test]
    fn turning_off_a_count_preserves_custom_lines_and_translations() {
        let start = super::super::start("atoll.hologram", "Lobby").unwrap();
        let mut on = counting(&start, true, Some("grp_1"));
        on["lines"][1]["translations"]["en"] = json!("Pier · <destination_online:int>");
        assert_eq!(counting(&on, false, None), on);
        on["lines"][1]["translations"]["en"] = json!("Pier");
        assert_eq!(counting(&on, false, None), on);
        on["lines"][1]["packaged"] = json!(r"\<destination_online:int\>");
        let off = counting(&on, false, None);
        assert!(off.get("destination").is_none());
        assert_eq!(off["lines"], on["lines"]);
    }

    #[test]
    fn an_empty_line_is_named_like_on_the_page() {
        let mut payload = super::super::start("atoll.hologram", "Lobby").unwrap();
        payload["lines"][0] = text(" ");
        let errors = check(&Definition::default(), &payload);
        let (path, _) = errors.first_key_value().unwrap();
        assert_eq!(name(&payload, path).as_deref(), Some("Line 1"));
    }
}
