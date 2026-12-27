//! A single edit buffer across tabs. Keep the saved game with it for conflict
//! detection, and the template alongside it for defaults.
use atoll_ui::{Button, ButtonVariant, Choice, Select, TextField, TextKind, page::Details};
use dioxus::prelude::*;

use super::{
    actions::{Actions, Change},
    allowed,
    form::{self, Field, Form, Kind, Problem, Section, Template},
    model::Game,
    new::{LIGHT_HINT, light_choices},
};
use crate::{maps, workspace::Session};

#[derive(Clone, PartialEq)]
pub(super) struct Edit {
    pub base: Game,
    pub form: Form,
}

impl Edit {
    pub(super) fn from_game(game: &Game) -> Self {
        Self {
            base: game.clone(),
            form: game.form(),
        }
    }

    pub(super) fn dirty(&self) -> bool {
        let saved = self.base.form();
        self.form != saved
            && match self.form.input() {
                Ok(input) => saved.input().as_ref() != Ok(&input),
                Err(_) => true,
            }
    }
}

fn rare(field: &Field) -> bool {
    if field.path.starts_with("/values/markers/") {
        return true;
    }
    let Some(name) = field.path.strip_prefix("/values/numbers/") else {
        return false;
    };
    !matches!(
        name,
        "time_limit"
            | "target"
            | "interval"
            | "countdown"
            | "rounds"
            | "runs"
            | "hide_seconds"
            | "hunt_minutes"
            | "escape_seconds"
            | "ghosts"
            | "house"
            | "keys"
            | "turns"
            | "colours"
            | "quota"
            | "weapon"
            | "base_health"
    )
}

fn parts(form: &Form, template: &Template, more: bool) -> Vec<Section> {
    form.sections(Some(template))
        .into_iter()
        .filter_map(|mut section| {
            let marker = section.title == "Map markers";
            section.fields.retain(|f| rare(f) == more);
            if section.list.is_some() && marker != more {
                section.list = None;
            }
            (!section.fields.is_empty() || section.list.is_some()).then_some(section)
        })
        .collect()
}

fn options(path: &str) -> Option<(&'static str, &'static [&'static str])> {
    match path.strip_prefix("/values/numbers/")? {
        "house" => Some((
            "When the house hunts",
            &["Never", "Only when playing alone", "Always"],
        )),
        "keys" => Some(("Where keys start", &["Hidden", "Carried"])),
        "weapon" => Some(("Ghost weapon", &["Sword", "Axe", "Scythe"])),
        "face" => Some(("Show a face when caught", &["No", "Yes"])),
        _ => None,
    }
}

fn hint(field: &Field, default: &str) -> String {
    let mut hints = vec![];
    if default.is_empty() {
        hints.push("Added to this game".to_string());
    } else {
        hints.push(format!("Default {default}"));
    }
    if let Some(hint) = &field.hint {
        hints.push(hint.clone());
    }
    if field.label.to_lowercase().contains("tick") {
        hints.push("20 ticks per second".into());
    }
    hints.join(" · ")
}

#[component]
fn Rule(
    field: Field,
    default: String,
    saved: String,
    edit: Signal<Edit>,
    error: Option<String>,
    writable: bool,
) -> Element {
    let id = form::control(&field.path);
    let changed = saved != field.value;
    let path = field.path.clone();
    let update = move |value: String| edit.write().form.set(&path, value);
    rsx! {
        div { class:"games-rule", "data-changed":"{changed}",
            if let Some((label,choices)) = options(&field.path) {
                Select { id, label, value:field.value.clone(), error, disabled:!writable,
                    hint:default.parse::<usize>().ok().and_then(|i| choices.get(i)).map(|d| format!("Default {d}")),
                    options:choices.iter().enumerate().map(|(i,name)| Choice::new(i.to_string(),*name)).collect::<Vec<_>>(),
                    on_select:update }
            } else {
                TextField { id, label:field.label.clone(), value:field.value.clone(), error, read_only:!writable,
                    kind:if field.kind==Kind::Number { TextKind::Number } else { TextKind::Text },
                    hint:hint(&field,&default), on_edit:update }
            }
            if changed { span { class:"games-changed", "Changed" } }
        }
    }
}

#[component]
fn Sections(edit: Signal<Edit>, template: Template, more: bool, writable: bool) -> Element {
    let actions = use_context::<Actions>();
    let problems = (actions.problems)();
    let draft = edit.read();
    let saved = draft.base.form();
    let defaults = Form::new(Some(&template));
    let sections = parts(&draft.form, &template, more);
    rsx! {
        for section in sections {
            section { key:"{section.title}", class:"games-section",
                h2 { "{section.title}" }
                if section.title == "Map markers" {
                    p { class:"games-note", "Positions are in blocks. X and Z move along the ground. Y is the height." }
                } else if section.title == "Rewards" {
                    p { class:"games-note", "Atoll records the reward rules. It doesn’t pay out tokens yet." }
                }
                div { class:"games-fields",
                    for field in &section.fields {
                        Rule { key:"{field.path}", field:field.clone(),edit,writable,
                            saved:saved.text(&field.path),default:defaults.text(&field.path),
                            error:form::error_at(&problems,&field.path) }
                    }
                }
                if writable {
                    if let Some(list) = section.list {
                        div { class:"ui-row",
                            Button { id:"game-add-{list}", label:form::list_label(&list,true),
                                on_press:{ let list = list.clone(); move |_| edit.write().form.add(&list) } }
                            Button { id:"game-remove-{list}", label:form::list_label(&list,false),variant:ButtonVariant::Quiet,
                                disabled:section.fields.is_empty() || (list=="checkpoints" &&
                                    draft.form.values["markers"].get("checkpoint_2").is_none()),
                                on_press:move |_| edit.write().form.remove(&list) }
                        }
                    }
                }
            }
        }
    }
}

fn target(form: &Form, template: &Template, issue: &Problem) -> (String, String) {
    let id = form.target(&issue.path);
    let label = match issue.path.as_str() {
        "/name" => "Game name".into(),
        "/seed" => "Seed".into(),
        _ => form
            .sections(Some(template))
            .into_iter()
            .flat_map(|s| s.fields)
            .find(|f| form::control(&f.path) == id)
            .map_or_else(|| "Check the rules".into(), |f| f.label),
    };
    (id, label)
}

#[component]
pub(super) fn Rules(edit: Signal<Edit>, template: Template, latest: Game) -> Element {
    let session = use_context::<Session>();
    let mut actions = use_context::<Actions>();
    let writable = allowed(session, "game.scaffold") && !actions.busy();
    let current = edit();
    let saved = current.base.form();
    let changed = current.dirty();
    let newer = changed
        && (latest.form() != saved
            || current.base.draft_id != latest.draft_id
            || current.base.candidate != latest.candidate);
    let problems = (actions.problems)();
    let show_more = problems
        .iter()
        .any(|issue| matches!(issue.path.as_str(), "/seed" | "/values/dynamic_light"))
        || parts(&current.form, &template, true)
            .iter()
            .flat_map(|group| &group.fields)
            .any(|field| form::error_at(&problems, &field.path).is_some());
    let light = current.form.dynamic_light();
    let default_light = if template.values["dynamic_light"] == true {
        "As on the map"
    } else {
        "Always bright"
    };
    let save = move |_| {
        if actions.busy() {
            return;
        }
        actions.clear();
        let draft = edit.read();
        match draft.form.input() {
            Ok(input) => actions.start.call(Change::Save {
                input,
                base: Box::new(draft.base.clone()),
            }),
            Err(issues) => actions.problems.set(issues),
        }
    };
    rsx! {
        div { class:"games-sections",
            if !problems.is_empty() {
                section { role:"alert", class:"games-section games-error",
                    h2 { "Check these rules" }
                    for issue in &problems {
                        {
                            let (id, label) = target(&current.form,&template,issue);
                            rsx! {
                                div { class:"ui-row",
                                    Button { label,variant:ButtonVariant::Link,on_press:move |_| maps::focus(&id) }
                                    span { "{issue.message}" }
                                }
                            }
                        }
                    }
                }
            }
            Sections { edit, template:template.clone(), more:false, writable }
            for show_more in [show_more] {
              Details { key:"{show_more}", label:"More rules", open:show_more,
                remember:(!show_more).then_some("games.rules"),
                div { class:"games-sections",
                    div { class:"games-fields",
                        div { class:"games-rule",
                            TextField { id:"game-seed", label:"Seed", value:current.form.seed.clone(), read_only:!writable,
                                hint:"Default 1 · Changing it can redraw the map.",error:form::error_at(&problems,"/seed"),
                                on_edit:move |value| edit.write().form.seed=value }
                            if current.form.seed!=saved.seed { span { class:"games-changed","Changed" } }
                        }
                        div { class:"games-rule",
                            Select { id:"game-light-kind", label:"Light",options:light_choices(),disabled:!writable,
                                value:if light { "map" } else { "bright" },
                                hint:"Default {default_light} · {LIGHT_HINT}",
                                on_select:move |value:String| edit.write().form.set_dynamic_light(value=="map") }
                            if light!=saved.dynamic_light() { span { class:"games-changed","Changed" } }
                        }
                    }
                    Sections { edit,template:template.clone(),more:true,writable }
                }
              }
            }
            section { class:"games-section",
                h2 { "Name" }
                div { class:"games-fields",
                    div { class:"games-rule",
                        TextField { id:"game-name", label:"Game name", required:true, read_only:!writable, value:current.form.name.clone(),
                            hint:"Default {template.title}", error:form::error_at(&problems,"/name"),
                            on_edit:move |value| edit.write().form.name=value }
                        if current.form.name != saved.name { span { class:"games-changed","Changed" } }
                    }
                }
            }
            if changed {
                div { class:"games-save",role:"group", aria_label:"Unsaved rules",
                    p { if newer { "Someone changed the saved game. Discard your edits to see the new rules." }
                        else { "Unsaved changes" } }
                    Button { id:"game-reset", label:"Discard changes",variant:ButtonVariant::Quiet, disabled:!writable,
                        on_press:move |_| { actions.clear(); edit.set(Edit::from_game(&latest)); } }
                    Button { id:"game-save", label:"Save rules", variant:ButtonVariant::Game,
                        disabled:!writable || newer, pending:(actions.pending)().map(str::to_string), on_press:save }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::model::tests::game;

    #[test]
    fn retyping_the_saved_number_hides_the_save_bar() {
        let mut edit = Edit::from_game(&game());
        assert!(!edit.dirty());
        edit.form.set("/values/numbers/target", "7".into());
        assert!(edit.dirty());
        edit.form.set("/values/numbers/target", "3".into());
        assert!(!edit.dirty());
    }
}
