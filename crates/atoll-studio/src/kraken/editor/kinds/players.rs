//! The player list shown by Tab. Rank names are supplied by the game.

use std::collections::BTreeSet;

use atoll_content::rich_text::{Template, Value as Sample};
use atoll_ui::{Button, ControlSize, TextField};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Kind, Page, screen};
use crate::kraken::{
    editor::{
        Fields,
        controls::{Rows, problem, text as words},
        fields::{Definition, Errors, Form},
    },
    names,
    review::rich,
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.tab_list",
    page: |page| rsx! { Players {page} },
    check,
    name,
    shown: &["/header", "/footer", "/name_format", "/sorting_groups"],
    more: &["/locales"],
    technical: &["/refresh_ticks"],
};

fn name(_: &Value, path: &str) -> Option<String> {
    Some(
        match path.split('/').nth(1)? {
            "header" => "Above the names",
            "name_format" => "Player names",
            "footer" => "Below the names",
            "sorting_groups" => "Rank order",
            _ => return None,
        }
        .into(),
    )
}

fn valid(rank: &str) -> bool {
    !matches!(rank, "" | "." | "..")
        && rank.len() <= 32
        && rank.bytes().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'_')
        })
}

fn check(def: &Definition, value: &Value) -> Errors {
    let mut errors = Errors::new();
    for field in ["/header", "/footer"] {
        screen::check_text(def, value, field, (8, 256, 480), &mut errors);
    }
    screen::check_text(def, value, "/name_format", (1, 48, 180), &mut errors);
    let mut seen = BTreeSet::new();
    for (index, rank) in value["sorting_groups"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let rank = rank.as_str().unwrap_or_default();
        if !valid(rank) || !seen.insert(rank) {
            errors.insert(format!("/sorting_groups/{index}"),"Use a different rank name of up to 32 letters, numbers, dots, dashes or underscores.".into());
        }
    }
    errors
}

fn example_order(groups: &[Value]) -> [(&'static str, &'static str); 3] {
    let mut examples = [("Vale", "member"), ("Reef", "guest"), ("Sky", "staff")];
    examples.sort_by_key(|(_, rank)| {
        groups
            .iter()
            .position(|g| g == *rank)
            .unwrap_or(groups.len())
    });
    examples
}

fn example(source: &str, player: &str, rank: &str) -> Element {
    let Ok(template) = Template::parse(source) else {
        return rsx! {"{source}"};
    };
    let mut values = words::samples(&template);
    values.insert("player".into(), Sample::Text(player.into()));
    values.insert("rank".into(), Sample::Text(rank.into()));
    match template.render(&values) {
        Ok(line) => rich(&line.component),
        Err(_) => rsx! {"{source}"},
    }
}

#[component]
fn RankOrder(form: Form, writable: bool) -> Element {
    let mut body = form.body;
    let mut next = use_signal(String::new);
    let groups = body.read().payload["sorting_groups"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let labels = groups
        .iter()
        .filter_map(Value::as_str)
        .map(names::words)
        .collect::<Vec<_>>();
    let rank = next().trim().to_ascii_lowercase();
    let repeated = groups.iter().any(|g| g == rank.as_str());
    let error = if repeated {
        Some("That rank is already in the list.".to_owned())
    } else if !rank.is_empty() && !valid(&rank) {
        Some("Use up to 32 letters, numbers, dots, dashes or underscores.".to_owned())
    } else {
        None
    };
    let row = {
        let labels = labels.clone();
        use_callback(move |index: usize| {
            let label = labels.get(index).cloned().unwrap_or_default();
            rsx! {span {"{index+1}. {label}"}}
        })
    };
    rsx! {
        section { class:"kr-stack ce-ranks", aria_label:"Rank order",
            h4 {"Who comes first"}
            if !groups.is_empty() {
                if writable {
                    Rows {form:form.clone(),path:"/sorting_groups",names:labels,row}
                } else {
                    ol {for label in labels {li {"{label}"}}}
                }
                p {class:"ui-field-help","Other ranks come after these."}
            } else {
                p {class:"ui-field-help","All ranks are together."}
            }
            if let Some(issue)=problem(&form,"/sorting_groups") {
                p { class:"ui-field-error","{issue}" }
            }
            if writable && groups.len()<64 {
                TextField {id:"kr-next-rank",label:"Rank name",placeholder:"staff",value:next(),error:error.clone(),
                    hint:"Use the name your game supplies.",on_edit:move |value|next.set(value)}
                div {class:"ui-row",
                    Button {id:"kr-add-rank",label:"Add rank",size:ControlSize::Small,disabled:rank.is_empty() || error.is_some(),
                        on_press:move |_|{
                            let mut list=groups.clone();
                            list.push(json!(rank));
                            body.write().set("/sorting_groups",Value::Array(list));
                            next.set(String::new());
                        }}
                }
            }
        }
    }
}

#[component]
fn Players(page: Page) -> Element {
    let form = page.form.clone();
    let writable = page.writable;
    let selected = use_signal(String::new);
    let header = words::shown(&form, "/header");
    let names = words::shown(&form, "/name_format");
    let footer = words::shown(&form, "/footer");
    let groups = page.payload["sorting_groups"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let examples = example_order(groups);
    rsx! {
        aside {class:"ce-preview-column k-stack",aria_label:"Player list with example names",
            words::LanguageTabs {form:form.clone()}
            div {class:"ce-sky ce-screen ce-roster","data-theme":"dark",
                screen::Line {form:form.clone(),path:"/header",label:"Above the names",rows:2,selected,writable,
                    {words::drawn(&header)} }
                screen::Line {form:form.clone(),path:"/name_format",label:"Player names",selected,writable,
                    for (player,rank) in examples {
                        span {class:"ce-player",title:"{rank}",{example(&names,player,rank)}}
                    }
                }
                screen::Line {form:form.clone(),path:"/footer",label:"Below the names",rows:2,selected,writable,
                    {words::drawn(&footer)} }
            }
            if writable {p {class:"ui-field-help","Choose a line to change it. The same format applies to every name."}}
            screen::Saved {page:page.clone()}
        }
        Fields {writable,
            RankOrder {form:form.clone(),writable}
            screen::Options {form}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unlisted_ranks_follow_the_last_named_rank() {
        assert_eq!(
            example_order(&[json!("staff"), json!("guest")]).map(|(name, _)| name),
            ["Sky", "Reef", "Vale"]
        );
        assert!(valid("team.lead-2"));
        assert!(!valid(".."));
    }
}
