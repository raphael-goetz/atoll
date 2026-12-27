//! Keep exceptional choices available without making people set a target,
//! revision or type version before they can work on an ordinary item.

use super::*;
use atoll_ui::page::CopyField;

#[component]
pub(super) fn Install(on_done: EventHandler<String>) -> Element {
    let cms = use_context::<Cms>();
    let mut pending = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    if !cms.can("schema.install_builtins") {
        return rsx! { p { "Ask an administrator to install the built-in types." } };
    }
    let install = move |_| {
        if *pending.peek() || !cms.connected() {
            return;
        }
        pending.set(true);
        problem.set(None);
        spawn(async move {
            let result = cms.write("schema.install_builtins", json!({})).await;
            pending.set(false);
            match result {
                Ok(done) => {
                    let differing = done["differing"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(plural)
                        .collect::<Vec<_>>();
                    let mut message = "Built-in types installed.".to_owned();
                    if !differing.is_empty() {
                        message += &format!(
                            " These types already have different definitions and stayed as they were: {}.",
                            differing.join(", ")
                        );
                    }
                    on_done.call(message);
                }
                Err(error) => problem.set(Some(error.message)),
            }
        });
    };
    rsx! {
        Button { id:"kr-install", label:"Install built-in types", disabled:!cms.connected(),
            pending:pending().then(|| "Installing".to_owned()), on_press:install }
        if let Some(message) = problem() {
            p { role:"alert", class:"ui-field-error", "{message}" }
        }
    }
}

#[component]
pub(in crate::kraken) fn Types() -> Element {
    let cms = use_context::<Cms>();
    let mut list = use_resource(move || catalog::versions(cms));
    let mut receipt = use_signal(|| None::<String>);
    let create = View::Designer {
        schema: String::new(),
        version: 0,
    }
    .route(Some(cms.network), cms.env);
    let can = cms.can("schema.register") && cms.can("schema.check");
    let actions = can.then(|| rsx! {
        Button { label:"New type", variant:ButtonVariant::Game, icon:Glyph::Plus, shell_link:true, href:create.to_string() }
    });
    let summary =
        rsx! { "Define the fields you need for something your game uses, like a quest or a shop." };
    rsx! {
        PageHead { title:"Own types", back:back(cms), summary, actions }
        if let Some(message) = receipt() {
            Banner { tone:AlertTone::Success,title:"Types installed",body:message,
                on_dismiss:move |_|receipt.set(None) }
        }
        match &*list.read() {
            None => rsx! { p { role:"status","Loading types…" } },
            Some(Err(e)) => rsx! {
                EmptyState { title:"Can’t load types",kind:EmptyKind::Unavailable,guidance:e.message.clone(),
                    action:rsx! {Button {label:"Try again", on_press:move |_|list.restart()} } }
            },
            Some(Ok(families)) => rsx! {
                div { class:"k-stack",
                    if families.keys().all(|schema| names::built_in(schema)) {
                        if can { p { "Choose “New type” to add your first one." } }
                        else { p { "There are no custom types on this network yet." } }
                    }
                    for (schema,versions) in families.iter().filter(|(schema,_)| !names::built_in(schema)) {
                        TypeRow { key:"{schema}", schema:schema.clone(), versions:versions.clone() }
                    }
                    if families.keys().any(|schema| names::built_in(schema)) {
                        details { class:"ui-disclosure",
                            summary { "Built-in types" }
                            for (schema,versions) in families.iter().filter(|(schema,_)| names::built_in(schema)) {
                                TypeRow { key:"{schema}", schema:schema.clone(), versions:versions.clone() }
                            }
                        }
                    }
                    if names::incomplete(families) {
                        div { class:"ui-row", Install { on_done:move |message| {
                            receipt.set(Some(message));
                            list.restart();
                        } } }
                    }
                }
            },
        }
    }
}

#[component]
fn TypeRow(schema: String, versions: BTreeSet<u32>) -> Element {
    let cms = use_context::<Cms>();
    let mut version = use_signal(|| versions.last().copied().unwrap_or_default());
    let href = View::Designer {
        schema: schema.clone(),
        version: version(),
    }
    .route(Some(cms.network), cms.env);
    rsx! {
        div { class:"k-type-line",
            strong { {plural(&schema)} }
            if versions.len() > 1 {
                Select { id:format!("kr-type-{}",dioxus::core::current_scope_id().0),
                    label:"Version", value:version().to_string(),
                    options:versions.iter().rev().map(|v| Choice::new(v.to_string(), format!("Version {v}"))).collect(),
                    on_select:move |s:String| if let Ok(v)=s.parse() { version.set(v); } }
            } else {
                span { class:"ui-field-help", "Version {version}" }
            }
            Link { to:href, "Open type" }
        }
    }
}

#[component]
pub(super) fn Options(
    data: Rc<Catalog>,
    kind: Kind,
    selected_version: Signal<u32>,
    target: Signal<String>,
    on_refresh: EventHandler<()>,
) -> Element {
    let mut expanded = use_signal(|| preferences::read("details", "content.options") == Some(1));
    rsx! {
        Button { label:"More options", variant:ButtonVariant::Quiet, expanded:expanded(),
            on_press:move |_| {
                expanded.toggle();
                preferences::write("details","content.options",usize::from(expanded()));
            } }
        if expanded() {
            div {class:"k-advanced",
                Preferences { data, kind, selected_version, target, on_refresh }
            }
        }
    }
}

#[component]
fn Preferences(
    data: Rc<Catalog>,
    kind: Kind,
    mut selected_version: Signal<u32>,
    mut target: Signal<String>,
    on_refresh: EventHandler<()>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut filters = use_context::<Signal<Filters>>();
    let f = filters();
    let schema = &kind.schema;
    let versions = &data.versions[schema];
    let design = View::Designer {
        schema: schema.clone(),
        version: selected_version(),
    }
    .route(Some(cms.network), cms.env);
    let mut selected = use_signal(String::new);
    let choices = data
        .entries
        .iter()
        .filter(|row| row.pin.schema == *schema)
        .collect::<Vec<_>>();
    let active = choices
        .iter()
        .find(|row| row.selection() == selected())
        .or_else(|| choices.first())
        .copied();
    let ids = choices
        .iter()
        .map(|r| r.author.as_str())
        .filter(|s| !s.is_empty())
        .collect::<BTreeSet<_>>();
    let installation = use_hook(crate::origin_client);
    let mut people =
        use_resource(move || super::super::release::staff_names(cms, installation.clone()));
    let directory = people.read();
    let directory = directory.as_ref().and_then(|r| r.as_ref().ok());
    let states = [
        "Changed, not published",
        "In review",
        "Changes requested",
        "Approved",
        "Published",
    ];
    rsx! {
        div {class:"k-grid",
            if cms.envs.len() > 1 {
                Select { id:"kraken-environment",label:"View content in", value:cms.environment(),
                    options:cms.envs.iter().map(|e|Choice::new(*e,environment_label(e))).collect(),
                    on_select:move |name| cms.go_in(name,View::Explorer) }
            }
            if !choices.is_empty() {
                Select { id:"kr-status",label:"Status",value:if f.status == states[0] { "Draft".to_owned() } else { f.status },
                    options: std::iter::once(Choice::new("","All states"))
                        .chain(states.into_iter().map(|s|Choice::new(if s == states[0] { "Draft" } else { s },s))).collect(),
                    on_select:move |v:String|filters.write().status=if v == "Draft" { states[0].into() } else { v } }
            }
            if versions.len() > 1 {
                Select { id:"kr-version", label:"Type version for new content", value:selected_version().to_string(),
                    options:versions.iter().rev().map(|v|Choice::new(v.to_string(),format!("Version {v}"))).collect(),
                    on_select:move |v:String| if let Ok(v)=v.parse() { selected_version.set(v); } }
            }
            if !data.drafts.is_empty() && (cms.can("draft.add") || cms.can("draft.patch")) {
                Select { id:"kr-draft-target",label:"Save with",value:target(),
                    hint:"You can add to changes you started yourself.",
                    options:std::iter::once(Choice::new("","New changes")).chain(data.drafts.clone()).collect(),
                    on_select:move |v|target.set(v) }
            }
        }
        div {class:"ui-row",
            Link { to:design, "Open type" }
            Link { to:View::Models.route(Some(cms.network),cms.env), "Model editor" }
            Button { label:"Refresh", icon:Glyph::Retry, on_press:on_refresh }
        }
        details { class:"ui-disclosure",
            summary { "Technical details" }
            div {class:"k-stack",
                p { "Published version {data.generation} · Type version {selected_version}" }
                CopyField { label:"Type key", value:schema.clone(), compact:true }
                if !ids.is_empty() {
                    Select { id:"kr-author", label:"Author",value:f.author,
                        options:std::iter::once(Choice::new("","All authors"))
                            .chain(ids.into_iter().map(|id| Choice::new(id,directory.and_then(|m|m.get(id)).map_or(id,String::as_str)))).collect(),
                        on_select:move |v|filters.write().author=v }
                    if people.read().as_ref().is_some_and(Result::is_err) {
                        Button {label:"Try loading names again", on_press:move |_|people.restart()}
                    }
                }
                if let Some(row) = active {
                    Select { id:"kr-pin",label:"Saved or published content",value:row.selection(),
                        options:choices.iter().map(|entry|Choice::new(entry.selection(), format!("{} · {} {}",entry.pin.key,entry.status,entry.name))).collect(),
                        on_select:move |v| selected.set(v) }
                    PinDetails { row:row.clone(), target:target(), data:data.clone() }
                }
            }
        }
    }
}

#[component]
fn PinDetails(row: Entry, target: String, data: Rc<Catalog>) -> Element {
    let cms = use_context::<Cms>();
    let mut edit = row.edit();
    if let View::Entry { draft, .. } = &mut edit
        && draft.is_empty()
        && cms.can("draft.patch")
    {
        *draft = target;
    }
    rsx! {
        p { "{row.status} · Revision {row.pin.revision} · Type version {row.pin.schema_version}" }
        CopyField { label:"Key",value:row.pin.key.clone(),compact:true }
        CopyField { label:"Content ID",value:row.pin.id.clone(),compact:true }
        if !row.author.is_empty() { CopyField { label:"Author ID",value:row.author,compact:true } }
        if row.delegated { p { "Proposed by an assistant. Make a personal copy in Publish to edit it." } }
        if row.pin.tombstone { p { "Marked for removal" } }
        if !row.pin.dependencies.is_empty() {
            details {class:"ui-disclosure",
                summary { "References ({row.pin.dependencies.len()})" }
                for edge in &row.pin.dependencies {
                    CopyField { label:data.keys.get(&edge.id).cloned().unwrap_or_else(||"Reference".into()), value:edge.id.clone(), compact:true }
                }
            }
        }
        if row.draft.is_empty() {
            p { class:"ui-field-help", "Edits start from the latest saved version on the network. Players keep the published version until you publish again." }
        } else {
            CopyField { label:"Draft ID",value:row.draft.clone(),compact:true }
        }
        div {class:"ui-row",
            if matches!(edit,View::Entry {..}) {
                Link { to:edit.route(Some(cms.network),cms.env), "Open " {kind_name(&row.pin.schema)} }
            }
            if !row.draft.is_empty() {
                Link { to:View::Review {draft:row.draft}.route(Some(cms.network),cms.env), "Review changes" }
            }
        }
    }
}
