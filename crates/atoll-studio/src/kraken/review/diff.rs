//! Always compare immutable pins through the semantic diff operation. For
//! the first generation there is no left release, so use the draft overlay.

use atoll_ui::{
    Badge, Button, Choice, CodeBlock, DiffMode, DiffView, Select, Tag, TagTone, TextField,
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Cms, diagnostic, text};

fn side(value: &Value) -> String {
    if let Some(inline) = value.get("value") {
        inline.to_string()
    } else if let Some(digest) = value.get("digest") {
        format!("{} bytes · {}", digest["bytes"], text(digest, "digest"))
    } else {
        "Absent".to_owned()
    }
}

fn label(row: &Value) -> &'static str {
    match text(row, "kind") {
        "revision" => "Revision",
        "key" => "Key",
        "schema" => "Type",
        "field" => "Field",
        "dependency" => "Reference",
        "dependent" => "Affected entry",
        "asset" => "Asset",
        "activation" => "Activation",
        _ => "Change",
    }
}

fn change(number: usize, row: &Value, revision: &str) -> Element {
    let path = text(row, "path");
    let id = row["id"].as_str().unwrap_or("Version");
    rsx! {
        article { class: "kr-stack", aria_label: "{id} · {path}",
            div { class: "ui-row",
                Tag { label: label(row), tone: TagTone::Blue }
                code { "{path}" }
                if let Some(id) = row["id"].as_str() {
                    atoll_ui::page::CopyField { label: "Content ID", value: id, compact: true }
                }
            }
            if matches!(revision, "before" | "after") {
                CodeBlock {
                    filename: if revision == "before" { format!("Before · Change {number}") } else { format!("After · Change {number}") },
                    code: side(&row[revision]),
                }
            } else if row["before"] == row["after"] {
                // A reference can be affected by a change upstream even
                // when the same dependency is present on both sides.
                CodeBlock {
                    filename: "Both revisions · Change {number}", code: side(&row["before"]),
                }
            } else {
                DiffView { label: "Change {number}", mode: DiffMode::Split,
                    before: side(&row["before"]), after: side(&row["after"]) }
            }
        }
    }
}

#[component]
fn Report(from: String, to: Value) -> Element {
    let cms = use_context::<Cms>();
    let guard = try_consume_context::<super::ReviewPin>();
    let mut limit = use_signal(|| 25usize);
    let mut revision = use_signal(|| "both".to_owned());
    let mut report = use_resource(move || {
        let input = json!({"from":from,"to":to});
        async move {
            if let Some(mut pin) = guard {
                pin.compared.set(false);
            }
            let summary = cms.read("release.diff_summary", input.clone()).await?;
            let rows = cms.pages("release.diff", input).await?;
            super::verify(cms, guard).await?;
            if let Some(mut pin) = guard {
                pin.compared.set(true);
            }
            Ok::<_, atoll_types::ApiError>((summary, rows))
        }
    });
    let result = report.read();
    match result.as_ref() {
        Some(Ok((summary, rows))) => rsx! {
            div { class: "k-stack",
                p { role: "status",
                    {format!("{} added · {} changed · {} removed", summary["added"],summary["changed"],summary["removed"])}
                }
                if summary["build_pending"] == true {
                    p { class: "ui-field-help", "Build outputs will be compared after submission." }
                }
                if rows.is_empty() { p { "No changes between these snapshots." } }
                if !rows.is_empty() {
                    details { class: "ui-disclosure",
                        summary { "Technical details" }
                        if let Some(counts) = summary["counts"].as_object() {
                            div { class: "ui-row",
                                for (name, count) in counts {
                                    Badge { key: "{name}", label: "{name} · {count}" }
                                }
                            }
                        }
                        Select { id: "kr-diff-version", label: "Show revision", value: revision(),
                            options: vec![Choice::new("both", "Both revisions"), Choice::new("before", "Before"), Choice::new("after", "After")],
                            on_select: move |v| revision.set(v) }
                        for (index, row) in rows.iter().take(limit()).enumerate() { {change(index + 1, row, &revision.read())} }
                        if rows.len() > limit() {
                            Button { label: "Show more changes", on_press: move |_| limit += 25 }
                        }
                    }
                }
            }
        },
        Some(Err(error)) => rsx! {
            p { class: "ui-field-error", role: "alert", "{diagnostic(error)}" }
            Button { label: "Retry comparison", on_press: move |_| report.restart() }
        },
        None => rsx! { p { role: "status", "Comparing snapshots…" } },
    }
}

#[component]
fn Initial(changes: Vec<Value>) -> Element {
    let mut guard = use_context::<super::ReviewPin>();
    use_effect(move || guard.compared.set(true));
    rsx! {
        p { class: "ui-field-help", "This is the first version here." }
        for row in &changes {
            div { class: "kr-stack",
                div { class: "ui-row",
                    if row["after"].is_null() {
                        Tag { label: "Removed", tone: TagTone::Red }
                        code { {text(&row["before"], "key")} }
                    } else {
                        Tag { label: "Added", tone: TagTone::Green }
                        code { {text(&row["after"], "key")} }
                        span { {format!("{} v{}", text(&row["after"], "schema"), row["after"]["schema_version"])} }
                    }
                }
                for path in row["fields"].as_array().into_iter().flatten() {
                    code { {path.as_str().unwrap_or_default()} }
                }
            }
        }
    }
}

async fn histories(cms: Cms) -> Result<Vec<Choice>, atoll_types::ApiError> {
    let current = cms.environment();
    let mut choices = Vec::new();
    for environment in std::iter::once(current.as_str())
        .chain(cms.envs.iter().copied().filter(|name| *name != current))
    {
        let rows = cms
            .pages("release.history", json!({"environment":environment}))
            .await?;
        for row in rows {
            let id = text(&row, "release_id");
            choices.push(Choice::new(
                id,
                format!(
                    "{} · Version {}",
                    crate::kraken::environment_label(environment),
                    row["generation"]
                ),
            ));
        }
    }
    Ok(choices)
}

#[component]
fn ReleaseSelect(
    id: String,
    label: String,
    choices: Vec<Choice>,
    mut selected: Signal<String>,
) -> Element {
    let guard = try_consume_context::<super::ReviewPin>();
    let mut options = choices;
    let mut custom =
        use_signal(|| !selected().is_empty() && !options.iter().any(|o| o.id == selected()));
    let mut typed = use_signal(|| if custom() { selected() } else { String::new() });
    if options.is_empty() {
        options.push(Choice::new("", "No published versions here"));
    }
    options.push(Choice::new("_custom", "Another version…"));
    rsx! {
        div { class: "kr-stack",
            Select {
                label, id: id.clone(), options, value: if custom() { "_custom".to_owned() } else { selected() },
                on_select: move |v| {
                    if let Some(mut pin) = guard { pin.compared.set(false); }
                    custom.set(v == "_custom");
                    selected.set(if custom() { String::new() } else { v });
                },
            }
            if custom() {
                TextField { id: "{id}-external", label: "Version ID", value: typed(),
                    on_edit: move |v| {
                        if let Some(mut pin) = guard { pin.compared.set(false); }
                        typed.set(v);
                        selected.set(String::new());
                    } }
                Button { label: "Use this version", disabled: typed.read().trim().is_empty(),
                    on_press: move |_| selected.set(typed.read().trim().to_owned()) }
            }
        }
    }
}

#[component]
fn Pair(draft: String, baseline: String, changes: Vec<Value>, choices: Vec<Choice>) -> Element {
    let compare = draft.is_empty();
    let mut options = choices.clone();
    if !compare && baseline.is_empty() {
        options.insert(0, Choice::new("_initial", "Empty environment"));
    }
    let from = use_signal(|| {
        if compare {
            choices
                .get(1)
                .or_else(|| choices.first())
                .map(|r| r.id.clone())
                .unwrap_or_default()
        } else if baseline.is_empty() {
            "_initial".to_owned()
        } else {
            baseline.clone()
        }
    });
    let to = use_signal(|| choices.first().map(|r| r.id.clone()).unwrap_or_default());
    let target = if compare {
        json!({"release":to()})
    } else {
        json!({"draft":draft})
    };
    rsx! {
        div { class: "k-stack",
            if compare && choices.is_empty() {
                p { "Publish your first version to compare it with another one." }
            }
            div { class: "k-grid",
                ReleaseSelect { id: "kr-from", label: "Before", choices: options, selected: from }
                if compare {
                    ReleaseSelect { id: "kr-to", label: "Compare with", choices, selected: to }
                }
            }
            if !compare && from() == "_initial" {
                Initial { changes }
            } else if !from.read().is_empty() && (!compare || !to.read().is_empty()) {
                for (left, right) in [(from(), target)] {
                    Report { key: "{left}/{right}", from: left, to: right }
                }
            } else {
                p { class: "ui-field-help", "Choose two versions to compare." }
            }
        }
    }
}

#[component]
pub(in crate::kraken) fn Comparison(
    draft: String,
    baseline: String,
    changes: Vec<Value>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut history = use_resource(move || histories(cms));
    rsx! {
        div { class: "k-stack",
            if !draft.is_empty() { h3 { "All changes" } }
            match history.read().as_ref() {
                Some(Ok(choices)) => rsx! { Pair { draft, baseline, changes, choices: choices.clone() } },
                Some(Err(error)) => rsx! {
                    p { class: "ui-field-error", role: "alert", "{diagnostic(error)}" }
                    Button { label: "Retry history", on_press: move |_| history.restart() }
                },
                None => rsx! { p { role: "status", "Loading versions…" } },
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn unchanged_reference_still_identifies_the_affected_dependency() {
        let row = json!({
            "kind":"dependent", "id":"greeting", "path":"/dependencies",
            "before":{"value":["message"]}, "after":{"value":["message"]}
        });
        let html = dioxus::ssr::render_element(change(3, &row, "both"));
        assert!(html.contains("Affected entry"));
        assert!(html.contains("Both revisions · Change 3") && html.contains("message"));
        assert!(!html.contains("No changes"));
    }

    #[test]
    fn semantic_changes_preserve_absence_null_markup_and_bounded_digests() {
        let mut dom = VirtualDom::new(|| {
            let field = json!({"kind":"field", "id":"greeting", "path":"/payload/text/translations/de",
                "before":{"value":null}, "after":{"value":"<bold>Hallo</bold>"}});
            let asset = json!({"kind":"asset", "path":"/artifacts/icon", "before":null,
                "after":{"digest":{"digest":"retained-hash","bytes":1234}}});
            rsx! { {change(1, &field, "both")} {change(2, &asset, "both")} }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for value in [
            "Field",
            "/payload/text/translations/de",
            "Before",
            "After",
            "null",
            "Absent",
            "&#60;bold&#62;Hallo",
            "Asset",
            "1234 bytes",
            "retained-hash",
            "class=\"ui-diff\"",
            "data-split=\"true\"",
            "role=\"region\"",
        ] {
            assert!(html.contains(value), "{value} missing in {html}");
        }
    }
}
