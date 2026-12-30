//! One box per text. The type stores a text once per language and once for
//! everybody else. A person sees that only when the texts differ or when they
//! add a language.

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::rich_text::{Kind, Template, Value as Sample, Values, normalize_locale};
use atoll_ui::{
    Button, ButtonVariant, Choice, ColorPicker, ControlSize, DropdownMenu, MenuItem, Select,
    TextField, TextKind, Toolbar, ToolbarAction, ToolbarPriority,
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Language, at, problem};
use crate::kraken::editor::{
    child,
    fields::{Body, Form},
};

/// The sixteen colours of the game.
const COLORS: [(&str, &str); 16] = [
    ("white", "White"),
    ("gray", "Gray"),
    ("dark_gray", "Dark gray"),
    ("black", "Black"),
    ("red", "Red"),
    ("dark_red", "Dark red"),
    ("gold", "Gold"),
    ("yellow", "Yellow"),
    ("green", "Green"),
    ("dark_green", "Dark green"),
    ("aqua", "Aqua"),
    ("dark_aqua", "Dark aqua"),
    ("blue", "Blue"),
    ("dark_blue", "Dark blue"),
    ("light_purple", "Light purple"),
    ("dark_purple", "Dark purple"),
];

/// Languages that a person can add by name. Any other code works too.
const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("de", "German"),
    ("fr", "French"),
    ("es", "Spanish"),
    ("it", "Italian"),
    ("nl", "Dutch"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("pt-BR", "Portuguese (Brazil)"),
    ("ru", "Russian"),
    ("tr", "Turkish"),
    ("cs", "Czech"),
    ("sv", "Swedish"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("zh-CN", "Chinese (simplified)"),
];

pub(in crate::kraken::editor) fn language_name(code: &str) -> String {
    LANGUAGES
        .iter()
        .find(|(known, _)| *known == code)
        .map_or_else(|| code.to_owned(), |(_, name)| (*name).to_owned())
}

/// What the game can fill in, in words.
pub(in crate::kraken::editor) fn insert_name(name: &str) -> String {
    match name {
        "online" => "Players online".into(),
        "server_online" => "Players on this server".into(),
        "group_online" => "Players on all copies of this server".into(),
        "destination_online" => "Players there now".into(),
        "server" => "This server’s name".into(),
        "group" => "The name of the game or server".into(),
        "time" => "The time".into(),
        "player" => "The player’s name".into(),
        "rank" => "The player’s rank".into(),
        "spectator" => "The player is watching".into(),
        "maintenance" => "Maintenance is on".into(),
        "queue_position" => "The player’s place in the queue".into(),
        name => crate::kraken::names::words(name),
    }
}

/// Values for the picture, so a line has the width it has in the game.
pub(in crate::kraken::editor) fn samples(template: &Template) -> Values {
    template
        .placeholders()
        .map(|(name, kind)| {
            let value = match kind {
                Kind::Int => Sample::Int(match name {
                    "online" => 42,
                    "queue_position" => 3,
                    _ => 12,
                }),
                Kind::Bool => Sample::Bool(true),
                Kind::Text => Sample::Text(
                    match name {
                        "player" => "Alex",
                        "server" | "group" => "Lobby",
                        "time" => "18:30",
                        "rank" => "Member",
                        name => name,
                    }
                    .to_owned(),
                ),
            };
            (name.to_owned(), value)
        })
        .collect()
}

/// The text as players see it, with sample values.
pub(in crate::kraken::editor) fn drawn(markup: &str) -> Element {
    let Some(line) = Template::parse(markup)
        .ok()
        .and_then(|template| template.render(&samples(&template)).ok())
    else {
        // Half a tag while somebody types. Show the letters.
        return rsx! { "{markup}" };
    };
    crate::kraken::review::rich(&line.component)
}

/// Letters only, for a name in a list or for a screen reader.
pub(in crate::kraken::editor) fn plain(markup: &str) -> String {
    Template::parse(markup)
        .ok()
        .and_then(|template| template.render(&samples(&template)).ok())
        .map_or_else(|| markup.to_owned(), |line| line.plain)
}

/// The selected tab is the write destination even when a translation is missing.
pub(in crate::kraken::editor) fn selected_tab(codes: &[String], chosen: &str) -> Option<String> {
    let [first, _, ..] = codes else {
        return None;
    };
    Some(
        codes
            .iter()
            .find(|code| code.as_str() == chosen)
            .unwrap_or(first)
            .clone(),
    )
}

/// The language that the page shows for one text.
pub(in crate::kraken::editor) fn tongue(document: &Value, text: &Value, chosen: &str) -> String {
    let known = |code: &str| text["translations"].get(code).is_some();
    let first = document["locales"]["network_default"]
        .as_str()
        .unwrap_or_default();
    if known(chosen) {
        chosen.to_owned()
    } else if known(first) {
        first.to_owned()
    } else {
        text["translations"]
            .as_object()
            .and_then(|all| all.keys().next().cloned())
            .unwrap_or_default()
    }
}

/// The text at this place in the language that the page shows.
pub(in crate::kraken::editor) fn shown(form: &Form, path: &str) -> String {
    let chosen = consume_context::<Language>().0();
    let body = form.body.read();
    let Some(text) = body.payload.pointer(path) else {
        return String::new();
    };
    text["translations"][tongue(&body.payload, text, &chosen)]
        .as_str()
        .or_else(|| text["packaged"].as_str())
        .unwrap_or_default()
        .to_owned()
}

/// The default follows an existing translation only while they agree.
pub(in crate::kraken::editor) fn edits_packaged(
    document: &Value,
    text: &Value,
    code: &str,
) -> bool {
    let synced = text["translations"]
        .get(code)
        .is_some_and(|old| *old == text["packaged"]);
    let first = document["locales"]["network_default"] == code;
    code.is_empty() || synced && (first || languages(document).len() <= 1)
}

pub(in crate::kraken::editor) fn say(body: &mut Body, path: &str, code: &str, words: &str) {
    let Some(mut text) = body.payload.pointer(path).cloned() else {
        return;
    };
    if edits_packaged(&body.payload, &text, code) {
        text["packaged"] = json!(words);
    }
    if !code.is_empty() {
        if !text["translations"].is_object() {
            text["translations"] = json!({});
        }
        text["translations"][code] = json!(words);
    }
    body.set(path, text);
    let words = format!("{path}/translations");
    body.form.touched.insert(child(&words, code));
    body.form.touched.insert(format!("{path}/packaged"));
}

/// Texts below a place that the host refuses: empty ones, and names or
/// answers that are wider than their line.
pub(in crate::kraken::editor) fn check(
    document: &Value,
    path: &str,
    one_line: bool,
    errors: &mut crate::kraken::editor::fields::Errors,
) {
    let Some(value) = document.pointer(path) else {
        return;
    };
    if !value["translations"].is_object() {
        if let Some(rows) = value.as_array() {
            for index in 0..rows.len() {
                check(document, &format!("{path}/{index}"), one_line, errors);
            }
        }
        return;
    }
    let mut look = |words: &Value, at: String| {
        let words = words.as_str().unwrap_or_default();
        if words.trim().is_empty() {
            errors.insert(at, "This text is empty. Write something.".into());
        } else if one_line && crate::kraken::editor::kinds::too_wide(words) {
            errors.insert(at, "This is too wide for one line. Shorten it.".into());
        }
    };
    for (code, words) in value["translations"].as_object().into_iter().flatten() {
        look(words, child(&format!("{path}/translations"), code));
    }
    look(&value["packaged"], format!("{path}/packaged"));
}

/// A text for a new line, answer or step, in every language of the entry.
pub(in crate::kraken::editor) fn fresh(document: &Value, words: &str) -> Value {
    let translations = languages(document)
        .into_iter()
        .map(|code| (code, json!(words)))
        .collect::<serde_json::Map<_, _>>();
    json!({"translations":translations,"packaged":words})
}

// A HUD text can have just a default, with no translations map yet.
fn localized(value: &Value) -> bool {
    value["translations"].is_object() || (value["kind"] == "text" && value["packaged"].is_string())
}

fn each_text(value: &Value, visit: &mut dyn FnMut(&Value)) {
    if localized(value) {
        visit(value);
    } else if let Some(fields) = value.as_object() {
        fields.values().for_each(|field| each_text(field, visit));
    } else if let Some(rows) = value.as_array() {
        rows.iter().for_each(|row| each_text(row, visit));
    }
}

fn change_texts(value: &mut Value, change: &dyn Fn(&mut Value)) {
    if localized(value) {
        change(value);
    } else if let Some(fields) = value.as_object_mut() {
        fields
            .values_mut()
            .for_each(|field| change_texts(field, change));
    } else if let Some(rows) = value.as_array_mut() {
        rows.iter_mut().for_each(|row| change_texts(row, change));
    }
}

/// Every language in use, the first one of the entry in front.
pub(in crate::kraken::editor) fn languages(document: &Value) -> Vec<String> {
    let mut codes = BTreeSet::new();
    each_text(document, &mut |text| {
        codes.extend(
            text["translations"]
                .as_object()
                .into_iter()
                .flat_map(|all| all.keys().cloned()),
        );
    });
    codes.extend(
        document["locales"]["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned),
    );
    let first = document["locales"]["network_default"]
        .as_str()
        .unwrap_or_default();
    let mut codes = codes.into_iter().collect::<Vec<_>>();
    codes.sort_by_key(|code| code != first);
    if codes.is_empty() && !first.is_empty() {
        codes.push(first.to_owned());
    }
    codes
}

/// A language setting of the entry, if it has one. An index with brackets would
/// write `null` into an entry without it, and the host refuses that.
fn locale_setting<'a>(document: &'a mut Value, setting: &str) -> Option<&'a mut Value> {
    document.get_mut("locales")?.get_mut(setting)
}

/// Add a language to the whole entry. Its texts start as a copy, so nothing
/// is missing while somebody translates one after the other.
fn add_language(body: &mut Body, code: &str) {
    let mut document = body.payload.clone();
    let source = document.clone();
    change_texts(&mut document, &|text| {
        if text["translations"].get(code).is_none() {
            let from = tongue(&source, text, "");
            let words = text["translations"]
                .get(&from)
                .unwrap_or(&text["packaged"])
                .clone();
            text["translations"][code] = words;
        }
    });
    if let Some(required) = locale_setting(&mut document, "required").and_then(Value::as_array_mut)
        && !required.iter().any(|known| known == code)
    {
        required.push(json!(code));
    }
    body.set("", document);
}

fn remove_language(body: &mut Body, code: &str) {
    let mut document = body.payload.clone();
    change_texts(&mut document, &|text| {
        if let Some(all) = text["translations"].as_object_mut() {
            all.remove(code);
        }
    });
    if let Some(required) = locale_setting(&mut document, "required").and_then(Value::as_array_mut)
    {
        required.retain(|known| known != code);
    }
    if let Some(links) = locale_setting(&mut document, "fallbacks").and_then(Value::as_object_mut) {
        links.retain(|from, to| from != code && to != code);
    }
    body.set("", document);
}

/// Byte positions of a selection that the browser counts in UTF-16 units.
fn bytes(source: &str, [start, end]: [usize; 2]) -> [usize; 2] {
    let byte = |units: usize| {
        let mut seen = 0;
        source
            .char_indices()
            .find(|(_, c)| {
                let here = seen >= units;
                seen += c.len_utf16();
                here
            })
            .map_or(source.len(), |(at, _)| at)
    };
    let (start, end) = (byte(start), byte(end));
    [start.min(end), start.max(end)]
}

/// Put a style around the selection, or take the same style away again. An
/// empty selection means the whole text. `None` if the selection cuts through
/// another style.
fn styled(source: &str, selection: Option<[usize; 2]>, tag: &str) -> Option<String> {
    let [start, end] = match selection.map(|range| bytes(source, range)) {
        Some([start, end]) if start < end => [start, end],
        _ => [0, source.len()],
    };
    let name = tag.split(':').next().unwrap_or(tag);
    let (open, close) = (format!("<{tag}>"), format!("</{name}>"));
    let (before, inside, after) = (&source[..start], &source[start..end], &source[end..]);
    let next = if let Some(words) = inside
        .strip_prefix(&open)
        .and_then(|rest| rest.strip_suffix(&close))
        .filter(|words| Template::parse(words).is_ok())
    {
        format!("{before}{words}{after}")
    } else if before.ends_with(&open) && after.starts_with(&close) {
        format!(
            "{}{inside}{}",
            &before[..before.len() - open.len()],
            &after[close.len()..]
        )
    } else {
        format!("{before}{open}{inside}{close}{after}")
    };
    (Template::parse(inside).is_ok() && Template::parse(&next).is_ok()).then_some(next)
}

pub(in crate::kraken::editor) fn inserted(
    source: &str,
    selection: Option<[usize; 2]>,
    piece: &str,
) -> Option<String> {
    let [start, end] = selection.map_or([source.len(); 2], |range| bytes(source, range));
    let next = format!("{}{piece}{}", &source[..start], &source[end..]);
    Template::parse(&next).is_ok().then_some(next)
}

/// Where the cursor of a box is. It stays there while a button has the focus.
pub(in crate::kraken::editor) fn selection(_id: &str) -> Option<[usize; 2]> {
    #[cfg(target_arch = "wasm32")]
    {
        let field = web_sys::window()?.document()?.get_element_by_id(_id)?;
        let read = |name: &str| {
            let value = js_sys::Reflect::get(&field, &name.into()).ok()?.as_f64()?;
            Some(value as usize)
        };
        Some([read("selectionStart")?, read("selectionEnd")?])
    }
    #[cfg(not(target_arch = "wasm32"))]
    None
}

fn placeholders(form: &Form) -> Vec<(String, Kind)> {
    let mut names = serde_json::from_value::<BTreeMap<String, Kind>>(
        form.def.schema["json_schema"]["x-atoll-bindings"].clone(),
    )
    .unwrap_or_default();
    let body = form.body.read();
    // A hologram that leads somewhere can count the players there.
    if body.payload["destination"].is_object() {
        names.insert("destination_online".into(), Kind::Int);
    }
    // A text says itself what can be put in.
    if let Ok(own) =
        serde_json::from_value::<BTreeMap<String, Kind>>(body.payload["placeholders"].clone())
    {
        names.extend(own);
    }
    names
        .into_iter()
        .filter(|(_, kind)| *kind != Kind::Bool)
        .collect()
}

pub(in crate::kraken::editor) fn tag_for(name: &str, kind: Kind) -> String {
    match kind {
        Kind::Text => format!("<{name}>"),
        Kind::Int => format!("<{name}:int>"),
        Kind::Bool => format!("<{name}:bool>"),
    }
}

/// `path` leads to an object with `translations` and `packaged`.
#[component]
pub(in crate::kraken::editor) fn TextBox(
    form: Form,
    path: String,
    label: String,
    /// Text that players can click. Only a chat text allows it.
    #[props(default)]
    links: bool,
    #[props(default = 2)] rows: u16,
    hint: Option<String>,
) -> Element {
    let chosen = use_context::<Language>().0();
    let text = at(&form, &path);
    let document = form.body.read().payload.clone();
    let tab = selected_tab(&languages(&document), &chosen);
    let many = tab.is_some();
    let code = tab.unwrap_or_else(|| tongue(&document, &text, &chosen));
    let words = shown(&form, &path);
    let packaged = text["packaged"].as_str().unwrap_or_default().to_owned();
    // Somebody wrote two different texts. Show both and merge nothing.
    let apart = !code.is_empty()
        && packaged != words
        && (document["locales"]["network_default"] == code.as_str()
            || !many
            || !document["locales"].is_object());
    let id = form.id(&path);
    let mut active = use_signal(|| false);
    let mut other = use_signal(|| None::<String>);
    let mut refused = use_signal(|| false);
    let mut body = form.body;
    let write = {
        let (path, code) = (path.clone(), code.clone());
        use_callback(move |words: String| {
            refused.set(false);
            say(&mut body.write(), &path, &code, &words);
        })
    };
    let caption = if many && text["translations"].get(&code).is_none() {
        format!("{label} ({}, showing fallback text)", language_name(&code))
    } else if many {
        format!("{label} ({})", language_name(&code))
    } else {
        label.clone()
    };
    let style = {
        let (id, words) = (id.clone(), words.clone());
        use_callback(
            move |tag: String| match styled(&words, selection(&id), &tag) {
                Some(next) => write.call(next),
                None => refused.set(true),
            },
        )
    };
    let insert = {
        let (id, words) = (id.clone(), words.clone());
        use_callback(
            move |piece: String| match inserted(&words, selection(&id), &piece) {
                Some(next) => write.call(next),
                None => refused.set(true),
            },
        )
    };
    let actions = [
        ("Bold", "bold"),
        ("Italic", "italic"),
        ("Underlined", "underlined"),
    ]
    .into_iter()
    .map(|(name, tag)| {
        ToolbarAction::new(name, ToolbarPriority::Primary, move || {
            style.call(tag.to_owned());
        })
        .id(format!("{id}-{tag}"))
    })
    .collect::<Vec<_>>();
    let inserts = placeholders(&form);
    let error = problem(&form, &path);
    rsx! {
        div { class:"kr-stack ce-text", "data-active":active().to_string(),
            onfocusin:move |_| if !active() { active.set(true) },
            TextField { id:id.clone(), label:caption, value:words, rows, kind:TextKind::Multiline,
                hint, error:if refused() { Some("Select words without cutting through a colour or style.".to_owned()) } else { error },
                on_edit:move |next| write.call(next) }
            div { class:"ce-text-tools", hidden:!active(),
                Toolbar { label:"Style of {label}", actions,
                    DropdownMenu { id:"{id}-color", label:"Colour",
                        items:COLORS.iter().map(|(key,name)|MenuItem::new(*key,*name))
                            .chain([MenuItem::new("other","Other…")]).collect::<Vec<_>>(),
                        on_select:move |key:String| {
                            if key == "other" { other.set(Some("#ffaa00".into())); }
                            else { style.call(format!("color:{key}")); }
                        } }
                    if !inserts.is_empty() {
                        DropdownMenu { id:"{id}-insert", label:"Insert",
                            items:inserts.iter().map(|(name,kind)|MenuItem::new(tag_for(name,*kind),insert_name(name))).collect::<Vec<_>>(),
                            on_select:move |piece| insert.call(piece) }
                    }
                    if links {
                        DropdownMenu { id:"{id}-link", label:"Link",
                            items:vec![MenuItem::new("click:help","Shows the help"),MenuItem::new("click:support","Asks the team for help")],
                            on_select:move |tag| style.call(tag) }
                    }
                }
                if let Some(color) = other() {
                    div { class:"kr-stack",
                        ColorPicker { id:"{id}-other", label:"Colour", value:color.clone(), on_edit:move |next|other.set(Some(next)) }
                        div { class:"ui-row",
                            Button { id:"{id}-use-color", label:"Use this colour", size:ControlSize::Small, on_press:move |_| {
                                style.call(format!("color:{}",color.to_lowercase()));
                                other.set(None);
                            } }
                            Button { label:"Cancel", variant:ButtonVariant::Quiet, size:ControlSize::Small, on_press:move |_|other.set(None) }
                        }
                    }
                }
            }
            if apart {
                TextField { id:"{id}-packaged", label:"For players with another language", value:packaged, rows, kind:TextKind::Multiline,
                    on_edit:{
                        let at = child(&path,"packaged");
                        move |next:String| body.write().set(&at,Value::String(next))
                    } }
            }
        }
    }
}

/// Which language the page shows, once there is more than one.
#[component]
pub(in crate::kraken::editor) fn LanguageTabs(form: Form) -> Element {
    let mut chosen = use_context::<Language>().0;
    let codes = languages(&form.body.read().payload);
    let Some(current) = selected_tab(&codes, &chosen()) else {
        return rsx! {};
    };
    rsx! {
        atoll_ui::SegmentedControl { id:"kr-language", label:"Language of the texts", selected:current,
            options:codes.iter().map(|code|Choice::new(code,language_name(code))).collect::<Vec<_>>(),
            on_select:move |code|chosen.set(code) }
    }
}

/// "More options, Languages": everything else about the `locales` of an entry.
#[component]
pub(in crate::kraken::editor) fn Languages(form: Form) -> Element {
    let mut chosen = use_context::<Language>().0;
    let mut body = form.body;
    let mut custom = use_signal(|| None::<String>);
    let document = body.read().payload.clone();
    let codes = languages(&document);
    let required = document["locales"]["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let first = document["locales"]["network_default"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let links = document["locales"]["fallbacks"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let mut options = vec![Choice::new("", "Add a language")];
    options.extend(
        LANGUAGES
            .iter()
            .filter(|(code, _)| !codes.iter().any(|known| known == code))
            .map(|(code, name)| Choice::new(*code, *name)),
    );
    options.push(Choice::new("other", "Other…"));
    let code_problem = custom()
        .filter(|code| !code.is_empty())
        .filter(|code| {
            normalize_locale(code).as_deref() != Some(code.as_str()) || codes.contains(code)
        })
        .map(|_| "Use a new code such as da or es-MX.".to_owned());
    let mut add = move |code: String| {
        add_language(&mut body.write(), &code);
        chosen.set(code);
        custom.set(None);
    };
    rsx! {
        super::Group { title:"Languages",
            div { id:form.id("/locales"), class:"k-stack",
                if codes.len() > 1 {
                    for code in &codes {
                        div { class:"ui-row ce-between", key:"{code}",
                            span { "{language_name(code)}" }
                            if *code != first {
                                Button { label:"Remove {language_name(code)}", variant:ButtonVariant::Quiet, size:ControlSize::Small,
                                    on_press:{ let code=code.clone(); move |_| remove_language(&mut body.write(),&code) } }
                            }
                        }
                        if document["locales"].is_object() && !required.contains(code) {
                            // An entry from elsewhere can allow gaps. Keep that visible.
                            p { class:"ui-field-help", "Texts can be missing in {language_name(code)}." }
                        }
                    }
                    if document["locales"].is_object() {
                        Select { id:form.id("/locales/network_default"), label:"Players with another language read", value:first.clone(),
                            options:codes.iter().map(|code|Choice::new(code,language_name(code))).collect::<Vec<_>>(),
                            on_select:move |code:String| body.write().set("/locales/network_default",Value::String(code)) }
                    }
                    for (from,to) in &links {
                        div { class:"ui-row ce-between", key:"{from}",
                            span { "{language_name(from)} reads {language_name(to.as_str().unwrap_or_default())}" }
                            Button { label:"Remove", variant:ButtonVariant::Quiet, size:ControlSize::Small,
                                on_press:{ let from=from.clone(); move |_| body.write().remove("/locales/fallbacks",&from) } }
                        }
                    }
                }
                Select { id:"kr-add-language", label:"Another language", value:"", options,
                    hint:"Every text starts as a copy that you can translate.",
                    on_select:move |code:String| match code.as_str() {
                        "" => {}
                        "other" => custom.set(Some(String::new())),
                        _ => add(code),
                    } }
                if let Some(code) = custom() {
                    TextField { id:"kr-language-code", label:"Language code", value:code.clone(), placeholder:"es-MX",
                        error:code_problem.clone(), on_edit:move |next|custom.set(Some(next)) }
                    div { class:"ui-row",
                        Button { label:"Add this language", size:ControlSize::Small, disabled:code.is_empty() || code_problem.is_some(),
                            on_press:move |_| add(code.clone()) }
                    }
                }
                super::Problem { form:form.clone(), path:"/locales" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document() -> Value {
        json!({"locales":{"network_default":"en","required":["en"]},
            "name":{"translations":{"en":"Guide"},"packaged":"Guide"},
            "lines":[{"translations":{"en":"Hi"},"packaged":"Hello"}]})
    }

    #[test]
    fn translating_a_hud_does_not_add_a_network_language_policy() {
        let hud = json!({"elements":[{"parts":[{"kind":"text","packaged":"Start"}]}]});
        let mut body = Body::new(hud.clone());
        add_language(&mut body, "en");
        add_language(&mut body, "de");
        say(&mut body, "/elements/0/parts/0", "de", "Los");
        assert_eq!(
            body.payload["elements"][0]["parts"][0],
            json!({
                "kind":"text","packaged":"Start","translations":{"en":"Start","de":"Los"}
            })
        );
        assert!(body.payload.get("locales").is_none());
        body.step(false);
        body.step(false);
        body.step(false);
        assert_eq!(body.payload, hud);
    }

    #[test]
    fn one_language_writes_both_texts_and_keeps_two_that_differ() {
        let mut body = Body::new(document());
        say(&mut body, "/name", "en", "Host");
        assert_eq!(
            body.payload["name"],
            json!({"translations":{"en":"Host"},"packaged":"Host"})
        );
        say(&mut body, "/lines/0", "en", "Hey");
        assert_eq!(
            body.payload["lines"][0],
            json!({"translations":{"en":"Hey"},"packaged":"Hello"})
        );
        body.step(false);
        assert_eq!(body.payload["lines"][0]["translations"]["en"], "Hi");
    }

    #[test]
    fn editing_a_missing_translation_leaves_both_fallbacks_alone() {
        let mut doc = document();
        doc["name"]["translations"]["de"] = json!("Gastgeber");
        let mut body = Body::new(doc);
        let code = selected_tab(&languages(&body.payload), "de").unwrap();
        assert_eq!(
            tongue(&body.payload, &body.payload["lines"][0], &code),
            "en"
        );
        say(&mut body, "/lines/0", &code, "Hallo");
        assert_eq!(
            body.payload["lines"][0],
            json!({"translations":{"en":"Hi","de":"Hallo"},"packaged":"Hello"})
        );

        body.payload["name"]["translations"] = json!({"de":"Gastgeber"});
        let first = selected_tab(&languages(&body.payload), "").unwrap();
        say(&mut body, "/name", &first, "Host");
        assert_eq!(body.payload["name"]["packaged"], "Guide");
        assert_eq!(body.payload["name"]["translations"]["en"], "Host");
    }

    #[test]
    fn a_new_language_is_complete_at_once_and_leaves_nothing_behind() {
        let original = document();
        let mut body = Body::new(original.clone());
        add_language(&mut body, "de");
        assert_eq!(languages(&body.payload), ["en", "de"]);
        assert_eq!(body.payload["locales"]["required"], json!(["en", "de"]));
        assert_eq!(body.payload["lines"][0]["translations"]["de"], "Hi");
        say(&mut body, "/name", "de", "Führer");
        assert_eq!(body.payload["name"]["packaged"], "Guide");
        assert_eq!(
            fresh(&body.payload, "New")["translations"],
            json!({"en":"New","de":"New"})
        );
        remove_language(&mut body, "de");
        assert_eq!(body.payload, original);
    }

    #[test]
    fn a_style_goes_around_the_selected_words_and_comes_off_again() {
        let bold = styled("Play now", Some([5, 8]), "bold").unwrap();
        assert_eq!(bold, "Play <bold>now</bold>");
        // The browser still has the word selected, now inside the tag.
        assert_eq!(styled(&bold, Some([11, 14]), "bold").unwrap(), "Play now");
        assert_eq!(
            styled("Go", None, "color:gold").unwrap(),
            "<color:gold>Go</color>"
        );
        // Two UTF-16 units for one letter before the selection.
        assert_eq!(
            styled("🎉 hi", Some([3, 5]), "italic").unwrap(),
            "🎉 <italic>hi</italic>"
        );
        assert_eq!(styled(&bold, Some([7, 14]), "italic"), None);
        assert_eq!(
            inserted("Now: ", Some([5, 5]), "<online:int>").unwrap(),
            "Now: <online:int>"
        );
        assert_eq!(plain("<bold><online:int></bold> online"), "42 online");
    }

    #[test]
    fn everything_the_game_fills_in_has_a_name_in_words() {
        #[cfg(not(target_arch = "wasm32"))]
        for schema in atoll_kraken::builtin::BindingCatalog::default().schemas() {
            for name in schema.json_schema["x-atoll-bindings"]
                .as_object()
                .into_iter()
                .flat_map(|all| all.keys())
            {
                assert!(!insert_name(name).contains('_'), "{name}");
            }
        }
    }
}
