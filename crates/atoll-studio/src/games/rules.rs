//! A single edit buffer across tabs. Keep the saved game with it for conflict
//! detection, and the template alongside it for defaults.
use std::collections::BTreeSet;

use atoll_ui::{
    Button, ButtonVariant, Choice, ControlSize, Select, TextField, TextKind, page::Details,
};
use dioxus::prelude::*;

use super::{
    actions::{Actions, Change},
    allowed,
    form::{self, Field, Form, Kind, Problem, Section, Template},
    model::Game,
    new::{LIGHT_HINT, light_choices},
    source::{ChooseMap, Pick, Selection},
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

    fn select_map(&mut self, (choice, _, players): Pick) {
        // A field still holds text after an edit. Leave invalid text in
        // place for the usual field error instead of silently replacing it.
        if let (Selection::Saved(_), Some(range)) = (&choice, players)
            && let Some(n) = self.form.number("/values/players").as_u64()
        {
            if n > u64::from(range.max) {
                self.form.set_places(range.max);
            } else if n < u64::from(range.min) {
                self.form.set_places(range.min);
            }
        }
        self.form.map = choice;
    }

    /// Whether somebody else saved this game since the editing began.
    pub(super) fn outdated(&self, latest: &Game) -> bool {
        latest.form() != self.base.form()
            || self.base.draft_id != latest.draft_id
            || self.base.candidate != latest.candidate
    }
}

fn rare(field: &Field) -> bool {
    if field.path.starts_with("/values/markers/") || field.path.starts_with("/values/rewards/") {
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
            | "night_minutes"
            | "lights_seconds"
            | "turn_seconds"
            | "ghosts"
            | "house"
            | "keys"
            | "quota"
            | "darkness"
            | "ghost_damage"
            | "ghost_health"
            | "rest_percent"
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
        "ghosts" => Some(("Ghosts", &["Atoll decides", "1", "2", "3"])),
        "keys" => Some((
            "Keys per haunted player",
            &["Atoll decides", "1", "2", "3", "4"],
        )),
        "house" => Some((
            "When the house hunts",
            &["Never", "Only when playing alone", "Always"],
        )),
        "darkness" => Some(("Darkness", &["Off", "On"])),
        _ => None,
    }
}

/// The label of a rule that is a choice rather than a number.
pub(super) fn label(path: &str) -> Option<&'static str> {
    options(path).map(|(label, _)| label)
}

/// A stored value in the words of its field.
pub(super) fn shown(path: &str, value: &serde_json::Value) -> String {
    let number = value.as_i64().or_else(|| value.as_bool().map(i64::from));
    if let Some(number) = number {
        if let Some((_, choices)) = options(path)
            && let Some(name) = usize::try_from(number).ok().and_then(|i| choices.get(i))
        {
            return (*name).to_owned();
        }
        if let Some(unit) = super::duration::Unit::at(path) {
            return unit.display(number);
        }
    }
    value.to_string()
}

fn hint(field: &Field, default: &str) -> String {
    let mut hints = vec![];
    if default.is_empty() {
        hints.push("Added to this game".to_string());
    } else {
        hints.push(format!("Default is {default}"));
    }
    if let Some(hint) = &field.hint {
        hints.push(hint.clone());
    }
    hints.join(" · ")
}

fn choice_hint(field: &Field, default: &str, choices: &[&str]) -> String {
    match (field.path.as_str(), default) {
        ("/values/numbers/ghosts", "0") => {
            "By default, Atoll picks one ghost per eight players.".into()
        }
        ("/values/numbers/keys", "0") => {
            "By default, Atoll chooses based on the group size.".into()
        }
        _ => default
            .parse::<usize>()
            .ok()
            .and_then(|i| choices.get(i))
            .map_or_else(|| hint(field, default), |name| format!("Default is {name}")),
    }
}

/// What is wrong with the rules, and which of it a person already sees. A
/// field complains once it is left, never while somebody types in it.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Marks {
    /// Found in the form, before any request.
    pub wrong: Memo<Vec<Problem>>,
    /// Found by the server.
    refused: Signal<Vec<Problem>>,
    left: Signal<BTreeSet<String>>,
    /// The field to look at once the rules are on screen.
    jump: Signal<Option<String>>,
}

pub(super) fn use_marks(edit: Option<Signal<Edit>>, template: Option<Template>) -> Marks {
    let actions = use_context::<Actions>();
    let left = use_signal(BTreeSet::new);
    let jump = use_signal(|| None);
    let wrong = use_memo(use_reactive((&edit, &template), move |(edit, template)| {
        let Some(edit) = edit else { return vec![] };
        let edit = edit.read();
        match &template {
            Some(template) if edit.form != edit.base.form() => edit.form.wrong(template),
            _ => vec![],
        }
    }));
    Marks {
        wrong,
        refused: actions.problems,
        left,
        jump,
    }
}

impl Marks {
    fn left(mut self, path: &str) {
        if !self.left.peek().contains(path) {
            self.left.write().insert(path.to_owned());
        }
    }

    /// The answer of the server is about the value before this edit.
    fn edited(mut self, path: &str) {
        if form::error_at(&self.refused.peek(), path).is_some() {
            self.refused
                .write()
                .retain(|problem| !form::covers(&problem.path, path));
        }
    }

    fn error(self, path: &str) -> Option<String> {
        self.left
            .read()
            .contains(path)
            .then(|| form::error_at(&self.wrong.read(), path))
            .flatten()
            .or_else(|| form::error_at(&self.refused.read(), path))
    }

    pub(super) fn count(self) -> usize {
        let wrong = self.wrong.read();
        let refused = self.refused.read();
        wrong.len()
            + refused
                .iter()
                .filter(|other| wrong.iter().all(|problem| problem.path != other.path))
                .count()
    }

    /// Show every problem in its field and go to the first one.
    pub(super) fn look(mut self, form: &Form) {
        let paths: Vec<_> = self.wrong.peek().iter().map(|p| p.path.clone()).collect();
        let first = paths
            .first()
            .cloned()
            .or_else(|| self.refused.peek().first().map(|p| p.path.clone()));
        self.left.write().extend(paths);
        self.jump.set(first.map(|path| form.target(&path)));
    }
}

/// Beside a blue button that has to wait for a rule.
#[component]
pub(super) fn NeedsLook(marks: Marks, on_look: EventHandler<()>) -> Element {
    let label = match marks.count() {
        0 => return rsx! {},
        1 => "1 rule needs a look".to_owned(),
        n => format!("{n} rules need a look"),
    };
    rsx! {
        Button { id:"game-look",label,variant:ButtonVariant::Link,on_press:on_look }
    }
}

/// A saved custom value is different from an unsaved edit. Restoring one
/// template default only edits the buffer, just like typing in that field.
#[component]
fn Setting(
    field_id: String,
    changed: bool,
    custom: bool,
    writable: bool,
    on_reset: EventHandler<()>,
    children: Element,
) -> Element {
    rsx! {
        div { class:"games-rule", "data-custom":"{custom}",
            {children}
            if changed || (custom && writable) {
                div { class:"ui-row",
                    if changed { span { class:"games-changed","Changed" } }
                    if custom && writable {
                        Button { id:"{field_id}-default",label:"Put it back",variant:ButtonVariant::Link,
                            size:ControlSize::Small,controls:field_id.clone(),described_by:"{field_id}-hint",
                            on_press:move |_| { on_reset.call(()); maps::focus(&field_id); } }
                    }
                }
            }
        }
    }
}

#[component]
fn Rule(
    field: Field,
    default: String,
    saved: String,
    edit: Signal<Edit>,
    marks: Marks,
    writable: bool,
) -> Element {
    let error = marks.error(&field.path);
    let id = form::control(&field.path);
    let differs = |other: &str| {
        if let Some(unit) = super::duration::Unit::at(&field.path)
            && let (Ok(value), Ok(other)) = (unit.parse(&field.value), unit.parse(other))
        {
            return value != other;
        }
        other != field.value
    };
    let changed = differs(&saved);
    let custom = !default.is_empty() && differs(&default);
    let path = field.path.clone();
    let update = move |value: String| {
        marks.edited(&path);
        edit.write().form.set(&path, value);
    };
    let left = field.path.clone();
    let reset = {
        let path = field.path.clone();
        let default = default.clone();
        move |_| {
            marks.edited(&path);
            edit.write().form.set(&path, default.clone());
        }
    };
    rsx! {
        Setting { field_id:id.clone(),changed,custom,writable,on_reset:reset,
            if let Some((label,choices)) = options(&field.path) {
                Select { id, label, value:field.value.clone(), error, disabled:!writable,
                    hint:choice_hint(&field,&default,choices),
                    options:choices.iter().enumerate().map(|(i,name)| Choice::new(i.to_string(),*name)).collect::<Vec<_>>(),
                    on_select:update }
            } else {
                TextField { id, label:field.label.clone(), value:field.value.clone(), error, read_only:!writable,
                    kind:if field.kind==Kind::Number { TextKind::Number } else { TextKind::Text },
                    hint:hint(&field,&default), on_edit:update, on_validate:move |_| marks.left(&left) }
            }
        }
    }
}

#[component]
fn Sections(
    edit: Signal<Edit>,
    template: Template,
    more: bool,
    writable: bool,
    marks: Marks,
    /// The game on the server, for the numbers that no version holds.
    latest: Game,
) -> Element {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let list_changed = move |list: &str| {
        let mut actions = actions;
        if actions.problems.peek().is_empty() {
            return;
        }
        let prefix = list.strip_prefix("kit-").map_or_else(
            || "/values/markers".to_owned(),
            |team| format!("/values/kits/{team}"),
        );
        // The list itself changed. Keep refusals for its remaining fields
        // and for other parts of the form.
        let current = edit.peek();
        let mut problems = actions.problems.write();
        problems.retain(|problem| {
            !form::covers(&problem.path, &prefix)
                && (!form::covers(&prefix, &problem.path)
                    || problem
                        .path
                        .strip_prefix("/values")
                        .and_then(|path| current.form.values.pointer(path))
                        .is_some())
        });
        if problems.is_empty() {
            actions.error.set(None);
        }
    };
    let live = latest.live.as_ref().filter(|live| live.host.is_some());
    let draft = edit.read();
    let saved = draft.base.form();
    let defaults = Form::new(Some(&template));
    let sections = parts(&draft.form, &template, more);
    rsx! {
        for section in sections {
            section { key:"{section.title}", class:"games-section",
                if section.title != "Rewards" {
                    h2 { "{section.title}" }
                }
                if section.title == "Map markers" {
                    p { class:"games-note", "Positions are in blocks. X and Z move along the ground. Y is the height." }
                } else if section.title == "Rewards" {
                    p { class:"games-note", "Atoll records the reward rules. It doesn’t pay out tokens yet." }
                }
                div { class:"games-fields",
                    for field in &section.fields {
                        Rule { key:"{field.path}", field:field.clone(),edit,writable,marks,
                            saved:saved.text(&field.path),default:defaults.text(&field.path) }
                    }
                }
                if section.title == form::BEFORE {
                    if let Some(live) = live {
                        if let Some(network) = session.network && allowed(session, "queue.settings.get") {
                            crate::queues::GameWaiting { key:"{live.group_id}/{live.revision}",
                                network,group:live.group_id,name:latest.name.clone(),
                                edit:allowed(session, "queue.settings.set") }
                        }
                    } else {
                        p { class:"games-note", "You choose the players needed when you open the game." }
                    }
                } else if section.title == "How long" && let Some(longest) = draft.form.longest() {
                    p { class:"games-note", "{longest}" }
                }
                if writable {
                    if let Some(list) = section.list {
                        div { class:"ui-row",
                            Button { id:"game-add-{list}", label:form::list_label(&list,true),
                                on_press:{ let list = list.clone(); move |_| {
                                    edit.write().form.add(&list);
                                    list_changed(&list);
                                } } }
                            Button { id:"game-remove-{list}", label:form::list_label(&list,false),variant:ButtonVariant::Quiet,
                                disabled:section.fields.is_empty() || (list=="checkpoints" &&
                                    draft.form.values["markers"].get("checkpoint_2").is_none()),
                                on_press:move |_| {
                                    edit.write().form.remove(&list);
                                    list_changed(&list);
                                } }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn Rules(
    edit: Signal<Edit>,
    template: Template,
    latest: Game,
    marks: Marks,
    /// The head of an open game has the blue button.
    open: bool,
    checking: bool,
) -> Element {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let writable = allowed(session, "game.scaffold") && !actions.busy() && !checking;
    let current = edit();
    let saved = current.base.form();
    let fractional = template.fractional_times(&saved);
    let changed = current.dirty();
    let newer = changed && current.outdated(&latest);
    let waits = marks.count() > 0;
    let rare = parts(&current.form, &template, true);
    let folded = |path: &str| {
        matches!(path, "/seed" | "/values/dynamic_light")
            || rare
                .iter()
                .flat_map(|group| &group.fields)
                .any(|field| form::covers(path, &field.path))
    };
    let show_more = marks
        .wrong
        .read()
        .iter()
        .chain(marks.refused.read().iter())
        .any(|issue| folded(&issue.path) && marks.error(&issue.path).is_some());
    // The server can refuse something that has no field of its own.
    let loose: Vec<_> = marks
        .refused
        .read()
        .iter()
        .filter(|issue| {
            !folded(&issue.path)
                && !parts(&current.form, &template, false)
                    .iter()
                    .flat_map(|group| &group.fields)
                    .any(|field| form::covers(&issue.path, &field.path))
        })
        .map(|issue| form::title(&issue.message))
        .collect();
    let mut jump = marks.jump;
    use_effect(move || {
        if let Some(id) = jump() {
            jump.set(None);
            maps::focus(&id);
        }
    });
    let light = current.form.dynamic_light();
    let map_light = template.values["dynamic_light"] == true;
    let default_light = if map_light {
        "As on the map"
    } else {
        "Always bright"
    };
    let limits = template.clone();
    let save = move |_| {
        if actions.busy() {
            return;
        }
        actions.clear();
        let draft = edit.read();
        match draft.form.rules_input(&limits) {
            Ok(input) => actions.start.call(Change::Save {
                input,
                base: Box::new(draft.base.clone()),
                template: Box::new(limits.clone()),
            }),
            // The button waits for these, so only a lost race gets here.
            Err(_) => marks.look(&draft.form),
        }
    };
    rsx! {
        div { class:"games-sections",
            for message in loose {
                p { role:"alert", class:"games-error", "{message}" }
            }
            if writable {
                ChooseMap { template:template.clone(), selected:current.form.map.clone(), source:latest.source_map.clone(),
                    on_change:move |pick| {
                        marks.edited("/map");
                        edit.write().select_map(pick);
                    } }
            }
            Sections { edit, template:template.clone(), more:false, writable, marks, latest:latest.clone() }
            for show_more in [show_more] {
              Details { key:"{show_more}", label:"More rules", open:show_more,
                remember:(!show_more).then_some("games.rules"),
                div { class:"games-sections",
                    div { class:"games-fields",
                        Setting { field_id:"game-seed", changed:current.form.seed!=saved.seed,
                            custom:current.form.seed!="1",writable,on_reset:move |_| edit.write().form.seed="1".into(),
                            TextField { id:"game-seed", label:"Seed", value:current.form.seed.clone(), read_only:!writable,
                                hint:if matches!(&current.form.map,Selection::Saved(_)) { "Default is 1. This changes the test seed and keeps your map." }
                                    else if current.form.template=="ghost-house" { "Default is 1. The seed determines the house and where players start." }
                                    else { "Default is 1. Changing it can redraw the map." },error:marks.error("/seed"),
                                on_validate:move |_| marks.left("/seed"),
                                on_edit:move |value| { marks.edited("/seed"); edit.write().form.seed=value; } }
                        }
                        Setting { field_id:"game-light-kind",changed:light!=saved.dynamic_light(),
                            custom:light!=map_light,writable,on_reset:move |_| edit.write().form.set_dynamic_light(map_light),
                            Select { id:"game-light-kind", label:"Light",options:light_choices(),disabled:!writable,
                                value:if light { "map" } else { "bright" },
                                hint:"Default is {default_light}. {LIGHT_HINT}",
                                on_select:move |value:String| edit.write().form.set_dynamic_light(value=="map") }
                        }
                    }
                    Sections { edit,template:template.clone(),more:true,writable,marks,latest:latest.clone() }
                }
              }
            }

            if changed {
                div { class:"games-save",role:"group", aria_label:"Unsaved rules",
                    p { if newer { "Someone changed the saved game. Discard your edits to see the new rules." }
                        else { "Unsaved changes" } }
                    Button { id:"game-reset", label:"Discard changes",variant:ButtonVariant::Quiet, disabled:!writable,
                        on_press:move |_| { actions.clear(); edit.set(Edit::from_game(&latest)); } }
                    if !open {
                        NeedsLook { marks,on_look:move |()| marks.look(&edit.peek().form) }
                    }
                    Button { id:"game-save", label:"Save rules",
                        variant:if open { ButtonVariant::Secondary } else { ButtonVariant::Game },
                        disabled:!writable || newer || waits, pending:actions.working(), on_press:save }
                }
            }
            if !fractional.is_empty() {
                Details { label:"Technical details",
                    p { "Saved times use 20 ticks per second." }
                    for time in fractional {
                        p { "{time}" }
                    }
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
    fn rewards_only_appear_under_more_rules() {
        let template: Template = serde_json::from_value(serde_json::json!({
            "template":"parkour","title":"Parkour","summary":"","numbers":[],
            "values":{"players":8,"rewards":{"win":10}}
        }))
        .unwrap();
        let form = Form::new(Some(&template));
        let has_reward = |more| {
            parts(&form, &template, more)
                .into_iter()
                .flat_map(|s| s.fields)
                .any(|f| f.path == "/values/rewards/win")
        };
        assert!(!has_reward(false));
        assert!(has_reward(true));
    }

    #[test]
    fn map_limits_use_the_player_count_typed_in_rules() {
        use crate::games::source::Players;
        use serde_json::json;

        let mut game = game();
        game.template = "ghost-house".into();
        game.values = json!({"players":16});
        let pin =
            serde_json::from_value(json!({"map":"hall","branch":"main","revision":"one"})).unwrap();
        let pick: Pick = (
            Selection::Saved(pin),
            "Hall".into(),
            Some(Players { min: 2, max: 8 }),
        );
        for (typed, shown) in [("6", "6"), ("1", "2"), ("12", "8"), ("many", "many")] {
            let mut edit = Edit::from_game(&game);
            edit.form.set("/values/players", typed.into());
            edit.select_map(pick.clone());
            assert_eq!(edit.form.text("/values/players"), shown);
        }
    }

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
