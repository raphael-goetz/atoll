//! Preview the saved revision. Bindings are always data, and the registry
//! resolves locale fallback, visibility, maintenance and layout limits.

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{Item, RichText, rich_text::Kind};
use atoll_ui::{Button, Choice, Select, StructuredView, TextField, TextKind};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Cms, diagnostic, text};

/// Only a known chat token or six hex digits can reach CSS. Pick an opaque
/// backing so a custom foreground stays readable in either Studio theme.
fn swatch(name: &str) -> Option<(String, &'static str)> {
    let light = "var(--chat-white)";
    let dark = "var(--chat-black)";
    let background = match name {
        "black" | "dark_blue" | "dark_red" | "dark_purple" | "dark_gray" | "blue" => light,
        "dark_green" | "dark_aqua" | "gold" | "gray" | "green" | "aqua" | "red"
        | "light_purple" | "yellow" | "white" => dark,
        _ => {
            let hex = name.strip_prefix('#')?;
            if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let rgb = u32::from_str_radix(hex, 16).ok()?;
            let channel = |shift: u32| {
                let v = f64::from((rgb >> shift) & 255) / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            let luminance = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0);
            return Some((name.into(), if luminance > 0.179 { dark } else { light }));
        }
    };
    Some((
        format!("var(--chat-{})", name.replace('_', "-")),
        background,
    ))
}

// Render literal text and inherited styles. Click actions, custom fonts and
// obfuscation never turn authored data into a browser action or unreadable text.
pub(in crate::kraken) fn rich(node: &Value) -> Element {
    let content = ["text", "translate", "keybind"]
        .into_iter()
        .find_map(|k| node[k].as_str())
        .unwrap_or_default();
    let swatch = swatch(text(node, "color"));
    let decoration = match (node["underlined"] == true, node["strikethrough"] == true) {
        (true, true) => Some("underline line-through"),
        (true, false) => Some("underline"),
        (false, true) => Some("line-through"),
        _ => None,
    };
    rsx! {
        span {
            color: swatch.as_ref().map(|(color, _)| color.as_str()),
            background_color: swatch.as_ref().map(|(_, background)| *background),
            font_weight: (node["bold"] == true).then_some("bold"),
            font_style: (node["italic"] == true).then_some("italic"),
            text_decoration: decoration,
            title: node.pointer("/hover_event/value/text").and_then(Value::as_str),
            "{content}"
            if let Some(children) = node["extra"].as_array() {
                for child in children { {rich(child)} }
            }
        }
    }
}

fn line(rendered: &Value) -> Element {
    let width = &rendered["pixels"];
    rsx! { div { title: "{width} estimated pixels", {rich(&rendered["component"])} } }
}

fn rendered(result: &Value) -> Element {
    let data = &result["preview"];
    let kind = text(result, "kind");
    let motd = if kind == "server_list" {
        &data["motd"]
    } else {
        data
    };
    rsx! {
        div { class: "ui-page kr-preview", "data-kind": kind,
            match kind {
                "message" => line(data),
                "sidebar" if data.is_null() => rsx! { "Hidden for this viewer" },
                "sidebar" => rsx! {
                    div { class: "ui-data-heading", {line(&data["title"])} }
                    for row in data["lines"].as_array().into_iter().flatten() { {line(row)} }
                },
                "tab_list" => rsx! {
                    {line(&data["header"])}
                    {line(&data["name"])}
                    {line(&data["footer"])}
                },
                "server_list" | "motd" => rsx! {
                    if kind == "server_list" {
                        div { class: "ui-row",
                            {line(&data["version"])}
                            if let Some(players) = data["players"].as_object() {
                                span { {format!("{} / {}", players["online"], players["max"])} }
                            } else { span { "Count hidden" } }
                        }
                    }
                    for row in motd["lines"].as_array().into_iter().flatten() { {line(row)} }
                },
                _ => rsx! { "No preview for this presentation." },
            }
        }
        if !data.is_null() {
            crate::kraken::Diagnostics { label:"Preview measurements", {measurements(kind, data, motd)} }
        }
    }
}

fn measurements(kind: &str, data: &Value, motd: &Value) -> Element {
    rsx! {
        div { class: "ui-row ui-field-help",
            if let Some(ticks) = motd["refresh_ticks"].as_u64() { span { "Refresh every {ticks} ticks" } }
            if let Some(order) = data["sort_index"].as_u64() { span { "Sort index {order}" } }
            if let Some(path) = data.pointer("/icon/path").and_then(Value::as_str) { span { "Icon · {path}" } }
            if kind == "message" { span { {format!("{} estimated pixels", data["pixels"])} } }
        }
    }
}

fn tooltip(item: &Item, locale: &str) -> Element {
    let translation = item.translations.get(locale);
    let name = translation.map_or(&item.display_name, |t| &t.display_name);
    let lore = translation.map_or(&item.lore, |t| &t.lore);
    let runs = |text: &RichText| {
        rsx! {
            div { for span in text { {rich(&json!(span))} } }
        }
    };
    rsx! {
        div { class: "ui-page kr-preview", "data-kind": "item",
            {runs(name)}
            for row in lore { {runs(row)} }
        }
        div { class: "ui-row",
            if let Some(rarity) = item.components.rarity { span { class: "kr-subtle", "{rarity:?}" } }
            span { class: "kr-subtle", {crate::kraken::names::words(item.material.as_str())} }
            if let Some(count) = item.components.max_stack_size { span { "Stack limit {count}" } }
        }
        if let Some(fallback) = &item.fallback {
            p { class: "ui-field-help", "Without the pack · {fallback.label} (" {crate::kraken::names::words(fallback.material.as_str())} ")" }
        }
    }
}

fn locales(payload: &Value) -> Vec<String> {
    fn collect(value: &Value, out: &mut BTreeSet<String>) {
        match value {
            Value::Array(values) => values.iter().for_each(|v| collect(v, out)),
            Value::Object(map) => {
                if let Some(translations) = map.get("translations").and_then(Value::as_object) {
                    out.extend(translations.keys().cloned());
                }
                for v in map.values() {
                    collect(v, out);
                }
            }
            _ => {}
        }
    }
    let mut names = BTreeSet::new();
    collect(payload, &mut names);
    let policy = &payload["locales"];
    names.extend(
        policy["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned),
    );
    if let Some(fallbacks) = policy["fallbacks"].as_object() {
        names.extend(fallbacks.keys().cloned());
    }
    let primary = text(policy, "network_default");
    names.remove(primary);
    std::iter::once(primary.to_owned()).chain(names).collect()
}

type Signature = BTreeMap<String, Kind>;
type Samples = BTreeMap<String, String>;

fn examples(signature: &Signature) -> Samples {
    signature
        .iter()
        .map(|(name, kind)| {
            let example = match kind {
                Kind::Int => "12",
                Kind::Bool => "false",
                Kind::Text => match name.as_str() {
                    "rank" => "member",
                    "time" => "12:00",
                    "server" | "group" => "Lobby",
                    _ => "Sailor",
                },
            };
            (name.clone(), example.to_owned())
        })
        .collect()
}

fn bindings(signature: &Signature, samples: &Samples) -> Result<Value, String> {
    let mut values = json!({});
    for (name, kind) in signature {
        let value = samples.get(name).map(String::as_str).unwrap_or_default();
        values[name] = match kind {
            Kind::Text => json!(value),
            Kind::Bool => json!(
                value
                    .parse::<bool>()
                    .map_err(|_| format!("Choose true or false for {name}."))?
            ),
            Kind::Int => json!(
                value
                    .parse::<i64>()
                    .map_err(|_| format!("Enter an integer for {name}."))?
            ),
        };
    }
    Ok(values)
}

#[component]
fn SampleEditor(signature: Signature, mut applied: Signal<Value>) -> Element {
    let mut samples = use_signal(|| examples(&signature));
    let values = bindings(&signature, &samples.read());
    // Cancel a pending refresh when the next character arrives. Rendering
    // both languages for every keystroke wastes several requests per edit.
    let _refresh = use_resource(use_reactive((&values,), move |(values,)| async move {
        if let Ok(values) = values
            && *applied.peek() != values
        {
            #[cfg(target_arch = "wasm32")]
            crate::live::wait(350).await;
            applied.set(values);
        }
    }));
    rsx! {
        details { class: "ui-disclosure",
            summary { "Example values" }
            div { class: "k-grid",
                for (name, kind) in signature {
                    if kind == Kind::Bool {
                        Select { key: "{name}", id: "kr-bind-{name}", label: name.clone(),
                            value: samples.read()[&name].clone(),
                            options: vec![Choice::new("false", "False"), Choice::new("true", "True")],
                            on_select: move |v| { samples.write().insert(name.clone(), v); }
                        }
                    } else {
                        TextField { key: "{name}", id: "kr-bind-{name}", label: name.clone(),
                            value: samples.read()[&name].clone(),
                            kind: if kind == Kind::Int { TextKind::Number } else { TextKind::Text },
                            on_edit: move |v| { samples.write().insert(name.clone(), v); }
                        }
                    }
                }
            }
            if let Err(message) = &values {
                p { class: "ui-field-error", role: "alert", "{message} The preview shows the last valid example." }
            }
        }
    }
}

#[component]
fn LocalePreview(draft: String, id: String, locale: String, samples: Signal<Value>) -> Element {
    let cms = use_context::<Cms>();
    let guard = try_consume_context::<super::ReviewPin>();
    let mut result = use_resource(move || {
        let input = json!({"draft_id":draft, "id":id, "locale":locale, "bindings":samples()});
        async move {
            let result = cms.read("draft.preview", input).await?;
            super::verify(cms, guard).await?;
            Ok::<_, atoll_types::ApiError>(result)
        }
    });
    if result.state().cloned() != UseResourceState::Ready {
        return rsx! { p { class: "ui-loading", role: "status", "Rendering preview…" } };
    }
    match &*result.read() {
        Some(Ok(preview)) => rendered(preview),
        Some(Err(error)) => rsx! {
            p { class: "ui-field-error", role: "alert", "{diagnostic(error)}" }
            Button { label: "Retry preview", on_press: move |_| result.restart() }
        },
        None => rsx! {},
    }
}

#[component]
fn Locales(draft: String, id: String, entry: Value, signature: Signature) -> Element {
    let payload = &entry["payload"];
    let choices = locales(payload);
    let mut first = use_signal(|| choices[0].clone());
    let mut second = use_signal(|| choices.get(1).cloned().unwrap_or_default());
    let samples = use_signal(|| bindings(&signature, &examples(&signature)).unwrap_or_default());
    let item = if entry["schema"] == "atoll.item" {
        match serde_json::from_value::<Item>(payload.clone()) {
            Ok(item) => Some(item),
            Err(_) => {
                return rsx! { p { class: "ui-field-error", "Cannot read this item definition." } };
            }
        }
    } else {
        None
    };
    let mut options = choices
        .iter()
        .map(|name| Choice::new(name, if name.is_empty() { "Packaged" } else { name }))
        .collect::<Vec<_>>();
    if item.is_some() {
        // Empty locale selects the packaged item name and lore. Reserve a
        // different sentinel for the optional second preview.
        options[0].id = "_packaged".into();
    }
    let selected = if first().is_empty() && item.is_some() {
        "_packaged".to_owned()
    } else {
        first()
    };
    let mut compare = options.clone();
    compare.insert(0, Choice::new("", "One locale"));
    rsx! {
        div { class: "k-stack",
            if !signature.is_empty() { SampleEditor { signature, applied: samples } }
            if choices.len() > 1 {
                div { class: "k-grid",
                    Select { id: "kr-locale", label: "Language", options, value: selected.clone(), on_select: move |v| first.set(v) }
                    Select { id: "kr-compare-locale", label: "Compare with", options: compare, value: second(), on_select: move |v| second.set(v) }
                }
            }
            div { class: "k-grid",
                for (index, locale) in [selected, second()].into_iter().enumerate().filter(|(_, l)| !l.is_empty()) {
                    section { key: "{index}/{locale}", class: "kr-stack",
                        if choices.len() > 1 || locale != "_packaged" {
                            h4 { if locale == "_packaged" { "Packaged" } else { "{locale}" } }
                        }
                        if let Some(item) = &item { {tooltip(item, &locale)} }
                        else {
                            LocalePreview { draft: draft.clone(), id: id.clone(), locale, samples }
                        }
                    }
                }
            }
        }
    }
}

async fn load(cms: Cms, entry: &Value) -> Result<Signature, String> {
    let signature = match text(entry, "schema") {
        "atoll.message" => entry["payload"]["placeholders"].clone(),
        "atoll.motd" | "atoll.tab_list" | "atoll.sidebar" | "atoll.server_list" => cms
            .read(
                "schema.describe",
                json!({"schema":entry["schema"], "version":entry["schema_version"]}),
            )
            .await
            .map_err(|e| diagnostic(&e))?["bindings"]
            .clone(),
        _ => json!({}),
    };
    let signature = if signature.is_null() {
        Signature::new()
    } else {
        serde_json::from_value(signature).map_err(|_| "Cannot read this binding signature.")?
    };
    Ok(signature)
}

#[component]
pub(in crate::kraken) fn Preview(draft: String, id: String, entry: Value) -> Element {
    let cms = use_context::<Cms>();
    // The editor and comparison already supply the exact saved revision.
    // Only the locale renderer resolves a draft ID and must recheck its pin.
    let target = entry.clone();
    let mut result = use_resource(move || {
        let target = target.clone();
        async move { load(cms, &target).await }
    });
    match &*result.read() {
        Some(Ok(signature)) => match text(&entry, "schema") {
            "atoll.message" | "atoll.motd" | "atoll.tab_list" | "atoll.sidebar"
            | "atoll.server_list" | "atoll.item" => {
                rsx! { Locales { draft, id, entry: entry.clone(), signature: signature.clone() } }
            }
            _ => rsx! {
                StructuredView { id: "kr-preview-payload", label: text(&entry, "key"),
                    value: entry["payload"].clone(), initially_expanded: true }
            },
        },
        Some(Err(message)) => rsx! {
            p { class: "ui-field-error", role: "alert", "{message}" }
            Button { label: "Retry preview", on_press: move |_| result.restart() }
        },
        None => rsx! { p { class: "ui-loading", role: "status", "Loading saved preview…" } },
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use atoll_content::rich_text::{Template, Values};

    #[test]
    fn previews_render_java_components_without_interpreting_authored_browser_actions() {
        let mut dom = VirtualDom::new(|| {
            let text = Template::parse("<color:gold><bold>Welcome</bold></color> <player>")
                .unwrap()
                .render(&Values::from([(
                    "player".into(),
                    atoll_content::rich_text::Value::Text("<a>Visitor</a>".into()),
                )]))
                .unwrap();
            let text = json!(text);
            let motd = json!({"refresh_ticks":20,"lines":[text,text]});
            rsx! {
                {rendered(&json!({"kind":"message","preview":text}))}
                {rendered(&json!({"kind":"sidebar","preview":null}))}
                {rendered(&json!({"kind":"sidebar","preview":{"title":text, "lines":[text], "refresh_ticks":5}}))}
                {rendered(&json!({"kind":"tab_list","preview":{"header":text,"footer":text,"name":text,"sort_index":4}}))}
                {rendered(&json!({"kind":"motd","preview":motd}))}
                {rendered(&json!({"kind":"server_list","preview":{"motd":motd,"version":text,"players":{"online":12,"max":100}}}))}
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for term in [
            "Welcome",
            "&#60;a&#62;Visitor",
            "Hidden for this viewer",
            "12 / 100",
            "--chat-gold",
            "bold",
        ] {
            assert!(html.contains(term), "missing {term}: {html}");
        }
        assert!(!html.contains("<a>Visitor"));
        assert!(swatch("#001122;background:red").is_none());
        assert_eq!(swatch("#fcfcfc").unwrap().1, "var(--chat-black)");
        assert_eq!(swatch("#111111").unwrap().1, "var(--chat-white)");
    }

    #[test]
    fn preview_timing_and_sort_order_remain_available_in_details() {
        let data = json!({"sort_index":4, "refresh_ticks":20});
        let html = dioxus::ssr::render_element(measurements("tab_list", &data, &data));
        assert!(html.contains("Refresh every 20 ticks"));
        assert!(html.contains("Sort index 4"));
    }

    #[test]
    fn packaged_and_translated_item_tooltips_keep_name_and_lore_together() {
        let mut dom = VirtualDom::new(|| {
            let item = serde_json::from_value(json!({
                "display_name":[{"text":"Token"}], "lore":[[{"text":"Board here"}]],
                "translations":{"de":{"display_name":[{"text":"Marke","bold":true}],
                    "lore":[[{"text":"Hier einsteigen"}]]}},
                "material":"minecraft:paper", "components":{"rarity":"rare","max_stack_size":16},
                "model":{"path":"hub:models/token.json","hash":"a".repeat(64)}
            }))
            .unwrap();
            rsx! { {tooltip(&item,"de")} }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for term in [
            "Marke",
            "Hier einsteigen",
            "Rare",
            "Paper",
            "Stack limit 16",
        ] {
            assert!(html.contains(term), "missing {term}: {html}");
        }
        assert!(!html.contains("Board here"));
        assert!(!html.contains("minecraft:paper"));
    }

    #[test]
    fn locale_comparison_and_sample_binding_types_come_from_the_snapshot() {
        let payload = json!({"locales":{"network_default":"en","required":["en","fr"],"fallbacks":{"de-AT":"de"}},
            "lines":[{"translations":{"en":"Hello","de":"Hallo"}}]});
        assert_eq!(locales(&payload), ["en", "de", "de-AT", "fr"]);
        let types = Signature::from([
            ("player".into(), Kind::Text),
            ("count".into(), Kind::Int),
            ("ready".into(), Kind::Bool),
        ]);
        let mut values = examples(&types);
        assert_eq!(
            bindings(&types, &values).unwrap(),
            json!({"player":"Sailor","count":12,"ready":false})
        );
        values.insert("count".into(), "1.5".into());
        assert!(bindings(&types, &values).is_err());
    }
}
