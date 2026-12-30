//! A chat line, the values its caller supplies, and its actual consumers.

use std::collections::BTreeMap;

use atoll_content::rich_text::{Kind as Binding, Node, Part, Template};
use atoll_ui::{Button, ButtonVariant, Choice, ControlSize, Select, TextField};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Kind, Page, screen};
use crate::kraken::{
    Cms, View,
    editor::{
        Fields, child,
        controls::{Language, Languages, MoreOptions, TextBox, text as words},
        fields::{Definition, Errors},
    },
    explorer::{message_sources, versions},
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.message",
    page: |page| rsx! { Message { page } },
    check,
    name,
    shown: &["/text", "/placeholders"],
    more: &["/locales"],
    technical: &[],
};

fn name(_: &Value, path: &str) -> Option<String> {
    match path.split('/').nth(1)? {
        "text" => Some("Chat text".into()),
        "placeholders" => Some("Values to insert".into()),
        _ => None,
    }
}

type Signature = BTreeMap<String, Binding>;

fn check(_: &Definition, document: &Value) -> Errors {
    let mut errors = Errors::new();
    words::check(document, "/text", false, &mut errors);
    let Ok(types) = serde_json::from_value::<Signature>(document["placeholders"].clone()) else {
        errors.insert(
            "/placeholders".into(),
            "Choose the values to insert again.".into(),
        );
        return errors;
    };
    let mut variant = |path: String, source: &Value, language: String| {
        let Ok(template) = Template::parse(source.as_str().unwrap_or_default()) else {
            return;
        };
        if template.validate(&types).is_err() {
            errors.insert(path, format!("Choose a value from Insert for {language}."));
        } else if let Some(missing) = types
            .keys()
            .find(|name| !template.placeholders().any(|(key, _)| key == name.as_str()))
        {
            errors.insert(
                path,
                format!(
                    "Insert “{}” in {language} or remove it from all languages.",
                    words::insert_name(missing)
                ),
            );
        } else if template.placeholders().next().is_none()
            && words::plain(source.as_str().unwrap_or_default())
                .trim()
                .is_empty()
        {
            errors.insert(path, "Write some text for players.".into());
        }
    };
    let text = &document["text"];
    variant(
        "/text/packaged".into(),
        &text["packaged"],
        "the default text".into(),
    );
    for (code, source) in text["translations"].as_object().into_iter().flatten() {
        variant(
            child("/text/translations", code),
            source,
            words::language_name(code),
        );
    }
    errors
}

/// A new value is a contract with the caller. Every translation must
/// contain it. Keep matching variants together, and append to distinct
/// translations without replacing their own wording.
fn insert(
    document: &Value,
    chosen: &str,
    selection: Option<[usize; 2]>,
    name: &str,
    kind: Binding,
) -> Option<Value> {
    let mut next = document.clone();
    let text = &document["text"];
    let shown = words::tongue(document, text, chosen);
    let original = text["translations"]
        .get(&shown)
        .unwrap_or(&text["packaged"])
        .as_str()?;
    let code = words::selected_tab(&words::languages(document), chosen).unwrap_or(shown);
    let tag = words::tag_for(name, kind);
    let changed = words::inserted(original, selection, &tag)?;
    let new = document["placeholders"].get(name).is_none();
    if new && document["placeholders"].as_object()?.len() >= 64 {
        return None;
    }
    let update = |source: &mut Value, current: bool| -> Option<()> {
        if current || new && source.as_str() == Some(original) {
            *source = json!(changed);
        } else if new {
            let before = source.as_str()?;
            let space = if before.is_empty() || before.ends_with(char::is_whitespace) {
                ""
            } else {
                " "
            };
            *source = json!(format!("{before}{space}{tag}"));
        } else {
            // A declared value can be missing in several translations while
            // the author rewrites them. Check the other lines at save time.
            return Some(());
        }
        let template = Template::parse(source.as_str()?).ok()?;
        template
            .placeholders()
            .any(|pair| pair == (name, kind))
            .then_some(())
    };
    update(
        &mut next["text"]["packaged"],
        words::edits_packaged(document, text, &code),
    )?;
    let translations = next["text"]["translations"].as_object_mut()?;
    if !code.is_empty() {
        translations
            .entry(code.clone())
            .or_insert_with(|| json!(original));
    }
    for (lang, source) in translations {
        update(source, lang == &code)?;
    }
    next["placeholders"][name] = json!(kind);
    Some(next)
}

/// Use parser offsets so escaped examples and unrelated tags survive.
fn without(source: &str, name: &str) -> Option<String> {
    fn offsets(nodes: &[Node], name: &str, out: &mut Vec<usize>) {
        for node in nodes {
            match &node.part {
                Part::Placeholder(key, _) if key == name => out.push(node.offset),
                Part::Span(_, children) => offsets(children, name, out),
                _ => {}
            }
        }
    }
    let mut starts = Vec::new();
    offsets(Template::parse(source).ok()?.nodes(), name, &mut starts);
    let mut next = source.to_owned();
    for start in starts.into_iter().rev() {
        let end = start + source.get(start..)?.find('>')? + 1;
        next.replace_range(start..end, "");
    }
    Some(next)
}

fn remove(document: &Value, name: &str) -> Option<Value> {
    let mut next = document.clone();
    next["placeholders"].as_object_mut()?.remove(name);
    let text = &mut next["text"];
    text["packaged"] = json!(without(text["packaged"].as_str()?, name)?);
    for (_, source) in text["translations"].as_object_mut()? {
        *source = json!(without(source.as_str()?, name)?);
    }
    Some(next)
}

#[component]
fn Sources(id: String) -> Element {
    let cms = use_context::<Cms>();
    let mut links = use_resource(move || {
        let id = id.clone();
        async move { message_sources(cms, &id).await }
    });
    let installed = use_resource(move || versions(cms));
    let library = |schema: &str, label: &str| {
        let families = installed.read();
        let Some(version) = families
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .and_then(|kinds| kinds.get(schema))
            .and_then(|versions| versions.last())
            .copied()
        else {
            return rsx! {"{label}"};
        };
        let route = View::Kind {
            schema: schema.into(),
            version,
        }
        .route(Some(cms.network), cms.env);
        rsx! {Link {to:route,"{label}"}}
    };
    rsx! {
        section { class:"kr-stack", aria_label:"Where this text is used",
            h4 { "Where this text is used" }
            match links.read().as_ref() {
                Some(Ok(rows)) if rows.is_empty()=>rsx!{ p { class:"ui-field-help","No links in this environment yet." } },
                Some(Ok(rows))=>rsx!{
                    for (label,view) in rows {
                        Link { to:view.route(Some(cms.network),cms.env), "{label}" }
                    }
                },
                Some(Err(_))=>rsx!{
                    p { "Could not check where this text is used." }
                    Button { label:"Try again", on_press:move |_|links.restart() }
                },
                None=>rsx!{ p {role:"status","Checking links…"} }
            }
            p { class:"ui-field-help",
                {library("atoll.network_settings","Maintenance")}
                " and " {library("atoll.game","game rules")}
                " can use this text. " {library("atoll.scene","Scenes")} " have their own lines."
            }
        }
    }
}

#[component]
fn NewValue(declared: Signature, add: Callback<(String, Binding)>) -> Element {
    let mut name = use_signal(String::new);
    let mut kind = use_signal(|| "text".to_owned());
    let key = name().trim().to_owned();
    let invalid = !atoll_content::rich_text::valid_placeholder(&key) || declared.contains_key(&key);
    rsx! {
        div {class:"kr-stack",
            TextField {id:"kr-value-name",label:"Another value from the game",value:name(),placeholder:"coins",
                hint:"Use the name the game supplies.",
                error:(!key.is_empty() && invalid).then(||"Choose a new name such as coins or team_score.".to_owned()),
                on_edit:move |next|name.set(next)}
            Select {id:"kr-value-kind",label:"What the game supplies",value:kind(),
                options:vec![Choice::new("text","Text"),Choice::new("int","A whole number"),Choice::new("bool","True or false")],
                on_select:move |next|kind.set(next)}
            Button {label:"Insert in all languages",disabled:invalid || declared.len()>=64,
                on_press:move |_|{
                    let binding=match kind().as_str() {"int"=>Binding::Int,"bool"=>Binding::Bool,_=>Binding::Text};
                    add.call((key.clone(),binding));
                    name.set(String::new());
                }}
        }
    }
}

#[component]
fn Message(page: Page) -> Element {
    let form = page.form.clone();
    let mut body = form.body;
    let language = use_context::<Language>().0;
    let mut failed = use_signal(|| false);
    let id = form.id("/text");
    let source = words::shown(&form, "/text");
    let declared = serde_json::from_value::<Signature>(page.payload["placeholders"].clone())
        .unwrap_or_default();
    let mut chips = declared.clone();
    for (key, kind) in [
        ("player", Binding::Text),
        ("online", Binding::Int),
        ("server", Binding::Text),
        ("rank", Binding::Text),
    ] {
        chips.entry(key.into()).or_insert(kind);
    }
    let add = {
        let id = id.clone();
        use_callback(move |(key, kind): (String, Binding)| {
            let next = insert(
                &body.peek().payload,
                &language.peek(),
                words::selection(&id),
                &key,
                kind,
            );
            failed.set(next.is_none());
            if let Some(next) = next {
                body.write().set("", next);
                crate::maps::focus(&id);
            }
        })
    };
    let take = use_callback(move |key: String| {
        let next = remove(&body.peek().payload, &key);
        failed.set(next.is_none());
        if let Some(next) = next {
            let mut body = body.write();
            body.set("", next);
            body.form.touched.insert("/text/packaged".into());
        }
    });
    rsx! {
        aside {class:"ce-preview-column k-stack", aria_label:"Chat with example values",
            div {class:"ce-sky ce-screen ce-chat","data-theme":"dark",
                button {class:"ce-screen-pick", r#type:"button", title:"Edit chat text",
                    onclick:move |_|crate::maps::focus(&id),
                    {words::drawn(&source)}
                }
            }
            screen::Saved {page:page.clone()}
            if !page.saved.id.is_empty() {
                Sources { key:"{page.saved.id}",id:page.saved.id.clone() }
            }
        }
        Fields {writable:page.writable,
            words::LanguageTabs {form:form.clone()}
            TextBox {form:form.clone(),path:"/text",label:"Chat text",links:true,rows:3}
            div {class:"kr-stack",
                h4 {"Insert"}
                div {class:"ce-screen-tools",
                    for (key,kind) in chips {
                        Button {key:"{key}",id:"kr-insert-{key}",label:words::insert_name(&key),
                            size:ControlSize::Small,on_press:{let key=key.clone();move |_|add.call((key.clone(),kind))} }
                    }
                }
                p {class:"ui-field-help","New values go into every language. The game must supply them when it shows the text."}
                if failed() { p {role:"alert","Finish the formatting and put the cursor between words. You can use up to 64 different values."} }
            }
            MoreOptions {form:form.clone(),paths:vec!["/locales".to_owned(),"/placeholders".to_owned()],
                if !declared.is_empty() {
                    div {class:"kr-stack",
                        h4 {"Remove from all languages"}
                        for key in declared.keys() {
                            Button {key:"{key}",id:"kr-remove-{key}",label:format!("Remove {}",words::insert_name(key)),
                                variant:ButtonVariant::Quiet,size:ControlSize::Small,
                                on_press:{let key=key.clone();move |_|take.call(key.clone())} }
                        }
                    }
                }
                NewValue {declared:declared.clone(),add}
                Languages {form}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserting_an_existing_value_on_a_missing_tab_keeps_the_fallback() {
        let mut start = super::super::start("atoll.message", "Hello").unwrap();
        start["locales"]["required"] = json!(["en", "de"]);
        start["placeholders"] = json!({"player":"text"});
        start["text"] = super::super::text("Hello <player>");
        let next = insert(&start, "de", None, "player", Binding::Text).unwrap();
        assert_eq!(next["text"]["translations"]["de"], "Hello <player><player>");
        assert_eq!(next["text"]["translations"]["en"], "Hello <player>");
        assert_eq!(next["text"]["packaged"], "Hello <player>");
    }

    #[test]
    fn a_missing_value_can_be_put_back_one_language_at_a_time() {
        let mut start = super::super::start("atoll.message", "Hello").unwrap();
        start["text"] = super::super::text("Hello ");
        start["placeholders"] = json!({"player":"text"});
        start["text"]["translations"]["de"] = json!("Hallo ");
        let first = insert(&start, "de", None, "player", Binding::Text).unwrap();
        assert_eq!(first["text"]["translations"]["de"], "Hallo <player>");
        assert_eq!(first["text"]["translations"]["en"], "Hello ");
        assert!(check(&Definition::default(), &first).contains_key("/text/translations/en"));
        let fixed = insert(&first, "en", None, "player", Binding::Text).unwrap();
        assert_eq!(fixed["text"]["packaged"], "Hello <player>");
        assert!(check(&Definition::default(), &fixed).is_empty());
    }

    #[test]
    fn one_insert_updates_the_signature_and_preserves_a_distinct_default() {
        let mut start = super::super::start("atoll.message", "Hello").unwrap();
        start["text"]["packaged"] = json!("Greetings");
        start["text"]["translations"]["de"] = json!("Hallo");
        let next = insert(&start, "de", Some([5, 5]), "player", Binding::Text).unwrap();
        assert_eq!(next["text"]["packaged"], "Greetings <player>");
        assert_eq!(next["text"]["translations"]["de"], "Hallo<player>");
        assert!(check(&Definition::default(), &next).is_empty());
        let mut drift = next.clone();
        drift["text"]["translations"]["de"] = json!("Hallo");
        assert!(check(&Definition::default(), &drift).contains_key("/text/translations/de"));
        assert_eq!(
            without(r"\<player\> <bold><player:text></bold>", "player").unwrap(),
            r"\<player\> <bold></bold>"
        );
        assert!(
            remove(&next, "player").unwrap()["placeholders"]
                .as_object()
                .unwrap()
                .is_empty()
        );
    }
}
