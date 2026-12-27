//! All three origins lead back to the same scoped library. Copying names
//! a branch, whose head the server pins when preparing the review.
use super::*;
use crate::integrations::settings::change::{Change, Save};
use atoll_ui::{ButtonVariant, Choice, Modal, ModalKind, Select};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Method {
    Upload,
    Template,
    Copy,
}

impl Method {
    fn id(self) -> &'static str {
        match self {
            Self::Upload => "new-map-upload",
            Self::Template => "new-map-template-start",
            Self::Copy => "new-map-copy",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Upload => "Upload a world",
            Self::Template => "Start from a template",
            Self::Copy => "Copy a map",
        }
    }
}

pub(super) fn methods(session: Session, items: &[Record]) -> Vec<Method> {
    let mut methods = Vec::new();
    if allowed(session, "map.import") && allowed(session, "upload.begin") {
        methods.push(Method::Upload);
    }
    if allowed(session, "map.create") {
        methods.push(Method::Template);
    }
    if allowed(session, "map.clone") && items.iter().any(|m| !m.archived && !m.branches.is_empty())
    {
        methods.push(Method::Copy);
    }
    methods
}

fn creation(
    method: Method,
    name: &str,
    category: &str,
    generator: &str,
    source: Option<&Selection>,
) -> Option<(&'static str, Value)> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let category = category.trim();
    let category = (!category.is_empty()).then_some(category);
    match method {
        Method::Copy => {
            let from = source?;
            Some((
                "map.clone",
                json!({"map":from.map,"branch":from.branch,"name":name,"category":category}),
            ))
        }
        Method::Template if matches!(generator, "void" | "flat") => Some((
            "map.create",
            json!({"name":name,"category":category,"generator":generator}),
        )),
        _ => None,
    }
}

#[component]
pub(super) fn NewMap(
    items: Vec<Record>,
    on_close: EventHandler<()>,
    on_created: EventHandler<String>,
) -> Element {
    let session = use_context::<Session>();
    let origins = methods(session, &items);
    let mut method = use_signal(|| None::<Method>);
    let mut name = use_signal(String::new);
    let mut category = use_signal(String::new);
    let mut generator = use_signal(|| "flat".to_owned());
    let mut source = use_signal(String::new);
    let mut branch = use_signal(String::new);
    let mut uploaded = use_signal(|| false);
    let mut review = use_signal(|| None::<Change>);
    let Some(choice) = method().filter(|v| origins.contains(v)) else {
        return rsx! {
            Modal { id: "new-map-origin", title:"New map", on_dismiss:on_close,
                div { class:"ui-stack", for origin in origins {
                    Button { id:origin.id(), label:origin.title(), full_width:true, on_press:move |_| method.set(Some(origin)) }
                } }
            }
        };
    };
    if review.read().is_some() {
        return rsx! {
            Save { client:session.client, request:review, scope:map_scope(session, name().trim()),
                on_saved:move |_| on_created.call(format!("Created {}.", name().trim())) }
        };
    }
    let copies = items
        .iter()
        .filter(|m| !m.archived && !m.branches.is_empty());
    let selected = copies.clone().find(|m| m.id == source());
    let from = selected.and_then(|m| {
        m.branches.get(&branch()).map(|revision| Selection {
            map: m.id.clone(),
            branch: branch(),
            revision: revision.clone(),
        })
    });
    let request = creation(choice, &name(), &category(), &generator(), from.as_ref());
    let summary = match choice {
        Method::Copy => format!(
            "Copy the saved version of {} on the {} branch. Later edits stay separate.",
            selected.map_or("the selected map", |m| m.name.as_str()),
            branch()
        ),
        Method::Template if generator() == "flat" => {
            "Create a flat world ready for building.".into()
        }
        Method::Template => "Create an empty world without terrain.".into(),
        Method::Upload => String::new(),
    };
    rsx! {
        Modal { id:"new-map-form", title:choice.title(), kind:ModalKind::Form, on_dismiss:on_close,
            actions:rsx! {
                if uploaded() {
                    Button { label:"Return to maps", variant:ButtonVariant::Game,
                        on_press:move |_| on_created.call("Upload received. Refresh maps if the import is still running.".into()) }
                } else {
                    Button { label:"Back", on_press:move |_| method.set(None) }
                }
                if choice != Method::Upload {
                    Button { id:"new-map-review", label:"Review map", variant:ButtonVariant::Game,
                        disabled:request.is_none() || !session.connected(),
                        on_press:move |_| if let Some((operation, input)) = request.clone() {
                            let action = format!("Create {}", name().trim());
                            review.set(Some(Change { op:operation, action, summary:summary.clone(), input, destructive:false }));
                        } }
                }
            },
            if choice == Method::Upload {
                // Keep the import result and omitted files visible until the
                // builder leaves the dialog.
                crate::library::WorldImport { on_imported:move |_| uploaded.set(true) }
            } else {
                div { class:"ui-stack",
                    if choice == Method::Copy {
                        Select { id:"new-map-source", label:"Map to copy", value:source(), required:true,
                            options:std::iter::once(Choice::new("", "Choose a map"))
                                .chain(copies.map(|m| Choice::new(&m.id, &m.name))).collect::<Vec<_>>(),
                            on_select:{
                                let items = items.clone();
                                move |id| {
                                    branch.set(items.iter().find(|m| m.id == id).and_then(Record::primary)
                                        .map(|s| s.branch).unwrap_or_default());
                                    source.set(id);
                                }
                            } }
                        if let Some(record) = selected {
                            Select { id:"new-map-branch", label:"Branch", value:branch(), required:true,
                                options:record.branches.keys().map(|b| Choice::new(b,b)).collect::<Vec<_>>(),
                                hint:"The copy starts with the last saved version and can be edited independently.",
                                on_select:move |b| branch.set(b) }
                        }
                    } else {
                        Select { id:"new-map-template", label:"Template", value:generator(),
                            options:vec![Choice::new("flat", "Flat plains"), Choice::new("void", "Empty sky")],
                            hint:"The terrain appears when you first open the world for building.",
                            on_select:move |g| generator.set(g) }
                    }
                    TextField { id:"new-map-name", label:"Map name", value:name(), required:true, on_edit:move |v| name.set(v) }
                    TextField { id:"new-map-category", label:"Category (optional)", value:category(),
                        hint:"Use a category to find related maps in the gallery.", on_edit:move |v| category.set(v) }
                    if !name.read().is_empty() || !category.read().is_empty() {
                        p { class:"ui-caption", role:"status", "This map hasn’t been saved yet." }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_named_template_or_an_explicit_source_can_be_reviewed() {
        assert!(creation(Method::Copy, "Copy", "", "flat", None).is_none());
        assert!(creation(Method::Template, " ", "Test", "void", None).is_none());
        assert!(creation(Method::Template, "Sky", "", "unknown", None).is_none());
        assert_eq!(
            creation(Method::Template, " Sky ", "", "void", None),
            Some((
                "map.create",
                json!({"name":"Sky","generator":"void","category":null})
            ))
        );
        let source = Selection {
            map: "original".into(),
            branch: "staging".into(),
            revision: "head".into(),
        };
        assert_eq!(
            creation(Method::Copy, "New", " Arena ", "void", Some(&source)),
            Some((
                "map.clone",
                json!({"name":"New","category":"Arena","map":"original","branch":"staging"})
            ))
        );
    }
}
