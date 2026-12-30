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
        Button { id:"kr-install", label:"Install built-in types", variant:ButtonVariant::Game, disabled:!cms.connected(),
            pending:pending().then(|| "Installing".to_owned()), on_press:install }
        if let Some(message) = problem() {
            p { role:"alert", class:"ui-field-error", "{message}" }
        }
    }
}

#[component]
pub(in crate::kraken) fn Types() -> Element {
    let cms = use_context::<Cms>();
    let (list, retry) = crate::live::use_kept(move || catalog::versions(cms));
    let snapshot = list.read();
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
    let summary = rsx! { "Choose the fields for a quest, shop or other kind of content." };
    rsx! {
        PageHead { title:"Own types", back:back(cms), summary, actions }
        if let Some(message) = receipt() {
            p { role:"status",class:"ui-field-help","{message}" }
        }
        if let Some(at)=snapshot.stale_since() { RefreshNotice {last_success:at,on_retry:retry} }
        match (&snapshot.value,&snapshot.error) {
            (None,None) => rsx! { p { class: "ui-loading", role:"status","Loading types…" } },
            (None,Some(e)) => rsx! {
                EmptyState { title:"Can’t load types",kind:EmptyKind::Unavailable,guidance:e.message.clone(),
                    action:rsx! {Button {label:"Try again", on_press:retry} } }
            },
            (Some(families),_) => rsx! {
                div { class:"k-stack",
                    if !can && families.keys().all(|schema|names::built_in(schema)) {
                        p { "No custom types yet" }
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
                            retry.call(());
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
            Link { to:href, {plural(&schema)} }
            if versions.len() > 1 {
                Select { id:format!("kr-type-{}",dioxus::core::current_scope_id().0),
                    label:"Version", value:version().to_string(),
                    options:versions.iter().rev().map(|v| Choice::new(v.to_string(), format!("Version {v}"))).collect(),
                    on_select:move |s:String| if let Ok(v)=s.parse() { version.set(v); } }
            } else {
                span { class:"ui-field-help", "Version {version}" }
            }
        }
    }
}

#[component]
pub(super) fn Preferences(
    data: Rc<Catalog>,
    kinds: Vec<Kind>,
    mut starter: Signal<Kind>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut filters = use_context::<Signal<Filters>>();
    let f = filters();
    let kind = starter();
    let schema = &kind.schema;
    let design = View::Designer {
        schema: schema.clone(),
        version: kind.version,
    }
    .route(Some(cms.network), cms.env);
    let ids = data
        .entries
        .iter()
        .filter(|row| f.includes(&row.pin.schema) && data.in_game(row, &f.game))
        .map(|r| r.author.as_str())
        .filter(|s| !s.is_empty())
        .collect::<BTreeSet<_>>();
    let installation = use_hook(crate::origin_client);
    let show_author = ids.len() > 1 || !f.author.is_empty();
    let mut people = use_resource(use_reactive((&show_author,), move |(show,)| {
        super::super::release::staff_names(cms, installation.clone().filter(|_| show))
    }));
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
            if !data.entries.is_empty() {
                Select {id:"kr-sort",label:"Order",value:if f.changed { "changed" } else { "name" },
                    options:vec![Choice::new("name","Sorted by name"),Choice::new("changed","Last changed first")],
                    on_select:move |v:String| {let mut f=filters.write();f.changed=v=="changed";f.remember();} }
                Select {id:"kr-filter-kind", label:"Kind",value:f.schema.clone(),
                    options:std::iter::once(Choice::new("","All kinds")).chain(
                        kinds.iter().filter(|k|k.count>0 && (k.schema==f.schema || group(&k.schema).is_some_and(|g|f.group==0 || g==f.group)))
                            .map(|k|Choice::new(&k.schema,plural(&k.schema)))).collect(),
                    on_select:move |s:String|{
                        if let Some(kind)=kinds.iter().find(|k|k.schema==s) {starter.set(kind.clone());}
                        filters.write().schema=s;
                    }}

                Select { id:"kr-status",label:"Status",value:if f.status == states[0] { "Draft".to_owned() } else { f.status.clone() },
                    options: std::iter::once(Choice::new("","All states"))
                        .chain(states.into_iter().map(|s|Choice::new(if s == states[0] { "Draft" } else { s },s))).collect(),
                    on_select:move |v:String|filters.write().status=if v == "Draft" { states[0].into() } else { v } }
            }
            if show_author {
                Select { id:"kr-author", label:"Author",value:f.author.clone(),
                    options:std::iter::once(Choice::new("","All authors"))
                        .chain(ids.into_iter().enumerate().map(|(i,id)| {
                            let name = directory.and_then(|m|m.get(id)).cloned().unwrap_or_else(||format!("Author {}",i+1));
                            Choice::new(id,name)
                        })).collect(),
                    on_select:move |v|filters.write().author=v }
                if people.read().as_ref().is_some_and(Result::is_err) {
                    Button {label:"Try loading names again", on_press:move |_|people.restart()}
                }
            }
        }
        div {class:"ui-row",
            if !f.schema.is_empty() {Link {to:design,"Edit type"}}
            if !f.schema.is_empty() || !f.status.is_empty() || !f.author.is_empty() || !f.search.is_empty() {
                Button { label:"Clear filters",variant:ButtonVariant::Quiet,on_press:move |_|filters.write().clear() }
            }
        }
    }
}

#[component]
pub(super) fn Technical(
    data: Rc<Catalog>,
    mut starter: Signal<Kind>,
    mut target: Signal<String>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut selected = use_signal(String::new);
    let chosen = starter();
    let kind = use_context::<Signal<Filters>>().read().schema.clone();
    let versions = data.versions.get(&chosen.schema);
    let several = versions.filter(|all| all.len() > 1 && !kind.is_empty());
    let choices = &data.entries;
    let active = choices
        .iter()
        .find(|row| row.selection() == selected())
        .or_else(|| choices.first());
    let (schema, version) = active.map_or((chosen.schema, chosen.version), |row| {
        (row.pin.schema.clone(), row.pin.schema_version)
    });
    rsx! {
        Details {label:"Technical details",remember:"content.library",
            div {class:"k-stack",
                p { if data.generation > 0 { "Published version {data.generation} · " } "Type version {version}" }
                CopyField { label:"Type key", value:schema.clone(), compact:true }
                if let Some(row) = active {
                    Select { id:"kr-pin",label:"Saved or published content",value:row.selection(),
                        options:choices.iter().map(|entry|Choice::new(entry.selection(), format!("{} · {} {}",entry.pin.key,entry.status,entry.name))).collect(),
                        on_select:move |v| selected.set(v) }
                    PinDetails { row:row.clone(), target:target(), data:data.clone() }
                }
                if let Some(versions) = several {
                    Select { id:"kr-version", label:"Type version for new content", value:chosen.version.to_string(),
                        options:versions.iter().rev().map(|v|Choice::new(v.to_string(),format!("Version {v}"))).collect(),
                        on_select:move |v:String| if let Ok(v)=v.parse() { starter.write().version=v; } }
                }
                if !data.drafts.is_empty() && (cms.can("draft.add") || cms.can("draft.patch")) {
                    Select { id:"kr-draft-target",label:"Save with",value:target(),
                        hint:"You can add to changes you started yourself.",
                        options:std::iter::once(Choice::new("","New changes")).chain(data.drafts.clone()).collect(),
                        on_select:move |v|target.set(v) }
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
        p { "{row.status} · Revision {row.pin.revision}" }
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
