//! The three decisions needed to create a playable game. The editor for
//! everything else belongs to the game, never to the list.
use atoll_types::game::MAX_PLACES;
use atoll_ui::{
    Choice as OptionChoice, Select, TextField, TextKind,
    page::{Choice, Details, Steps},
};
use dioxus::prelude::*;
use serde_json::Value;

use super::{
    actions::{Actions, Change, Feedback},
    form::{self, Form, Problem, Template},
    picture::Picture,
    source::{ChooseMap, Pick, Players, Selection},
};

#[derive(Clone, PartialEq)]
struct Setup {
    form: Form,
    custom_key: bool,
    custom_name: bool,
    needed: String,
    places: String,
    map_name: String,
    map_players: Option<Players>,
}

impl Setup {
    fn new(template: &Template, taken: &[String]) -> Self {
        let mut form = Form::new(Some(template));
        form.key = form::key_for(&form.name, taken);
        Self {
            custom_key: false,
            custom_name: false,
            needed: form::minimum(&form.values).to_string(),
            places: form::places(&form.values).to_string(),
            map_name: String::new(),
            map_players: None,
            form,
        }
    }

    fn select_map(&mut self, (map, name, players): Pick) {
        if self.form.map != map {
            self.map_name = name;
            self.map_players = players;
            self.form.map = map;
            self.places = u64::from(self.capacity())
                .min(form::places(&self.form.values))
                .to_string();
            self.needed = self.minimum().to_string();
        }
    }

    fn capacity(&self) -> u32 {
        self.map_players
            .map_or(MAX_PLACES, |p| p.max.min(MAX_PLACES))
    }

    fn minimum(&self) -> u32 {
        form::minimum(&self.form.values).max(self.map_players.map_or(1, |p| p.min))
    }

    fn name(&mut self, value: String, taken: &[String]) {
        self.custom_name = true;
        self.form.name = value;
        if !self.custom_key {
            self.form.key = form::key_for(&self.form.name, taken);
        }
    }

    fn choose(&mut self, template: &Template, taken: &[String]) {
        if self.form.template == template.template {
            return;
        }
        let mut next = Self::new(template, taken);
        if self.custom_name {
            next.name(self.form.name.clone(), taken);
        }
        if self.custom_key {
            next.custom_key = true;
            next.form.key.clone_from(&self.form.key);
        }
        next.form.seed.clone_from(&self.form.seed);
        *self = next;
    }

    fn identity(&self, taken: &[String]) -> Vec<Problem> {
        let mut problems = self.form.identity_problems();
        if taken.iter().any(|key| key == self.form.key.trim()) {
            problems.push(Problem::new(
                "/key",
                "Another game uses this key. Choose a different one.",
            ));
        }
        problems
    }

    fn request(&self) -> Result<(Value, u32), Vec<Problem>> {
        let least = self.minimum();
        let mut problems = vec![];
        let places = self.places.trim().parse::<u32>().unwrap_or(0);
        let needed = self.needed.trim().parse::<u32>().unwrap_or(0);
        let maximum = self.capacity();
        if !(least..=maximum).contains(&places) {
            problems.push(Problem::new(
                "/places",
                &format!("Choose {least} to {maximum} places."),
            ));
        }
        if !(least..=maximum).contains(&needed) || needed > places {
            problems.push(Problem::new(
                "/needed",
                &format!("Choose at least {least} and no more than the number of places."),
            ));
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        let mut form = self.form.clone();
        form.set_places(places);
        Ok((form.input()?, needed))
    }
}

pub(super) fn light_choices() -> Vec<OptionChoice> {
    vec![
        OptionChoice::new("bright", "Always bright"),
        OptionChoice::new("map", "As on the map"),
    ]
}

pub(super) const LIGHT_HINT: &str =
    "Development uses the map’s light. Games without saved terrain are always bright.";

#[component]
pub(super) fn Wizard(
    templates: Vec<Template>,
    taken: Vec<String>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut actions = use_context::<Actions>();
    let tests = super::allowed(
        use_context::<crate::workspace::Session>(),
        super::bots::TEST,
    );
    let mut setup = use_signal(|| Setup::new(&templates[0], &taken));
    let mut step = use_signal(|| 1usize);
    // Autofocus alone leaves the caret after the suggested name. Select it
    // once when entering this step, never again while the person types.
    #[cfg(target_arch = "wasm32")]
    use_effect(move || {
        use web_sys::wasm_bindgen::JsCast;
        if step() == 2
            && let Some(input) = web_sys::window()
                .and_then(|window| window.document())
                .and_then(|document| document.get_element_by_id("game-name"))
                .and_then(|element| element.dyn_into::<web_sys::HtmlInputElement>().ok())
        {
            let _ = input.focus();
            input.select();
        }
    });
    // Making a game asks only if its plan holds a surprise.
    if actions.asking() {
        return rsx! {};
    }
    let current = setup();
    let problems = (actions.problems)();
    let error = |path| form::error_at(&problems, path);
    let reveal = error("/key").is_some() || error("/seed").is_some();
    let next = match step() {
        1 => "Next: name it",
        2 => "Next: who plays",
        _ => "Make the game",
    };
    let advance = {
        let taken = taken.clone();
        move |_| {
            if actions.busy() {
                return;
            }
            actions.clear();
            match step() {
                1 => step.set(2),
                2 => {
                    let issues = setup.read().identity(&taken);
                    if issues.is_empty() {
                        step.set(3);
                    } else {
                        actions.problems.set(issues);
                    }
                }
                _ => match setup.read().request() {
                    Ok((input, minimum)) => actions.start.call(Change::Make { input, minimum }),
                    Err(issues) => actions.problems.set(issues),
                },
            }
        }
    };
    let least = current.minimum();
    let maximum = current.capacity();
    rsx! {
        Steps { title:"New game", step:step(), of:3, next,
            pending:actions.working(),
            disabled:step()==2 && matches!(current.form.map,Selection::Pick(_)),
            on_cancel:move |_| { actions.clear(); on_cancel.call(()); },
            on_back:move |_| { actions.clear(); step.set(step().saturating_sub(1).max(1)); },
            on_next:advance,
            div { class:"games-wizard",
                Feedback { fields:true }
                if step() == 1 {
                    p { "What should it be like? You can change the rules later." }
                    div { class:"games-choices",
                        for template in &templates {
                            Choice { key:"{template.template}", title:template.title.clone(),
                                detail:template.description(), selected:current.form.template == template.template,
                                picture:rsx! { Picture { template:template.template.clone() } },
                                on_select:{
                                    let template = template.clone();
                                    let taken = taken.clone();
                                    move |_| setup.write().choose(&template,&taken)
                                }
                            }
                        }
                    }
                } else if step() == 2 {
                    TextField { id:"game-name", label:"What is it called?", required:true, autofocus:true,
                        value:current.form.name.clone(),error:error("/name"),
                        on_edit:move |value| setup.write().name(value,&taken) }
                    if let Some(template) = templates.iter().find(|t| t.template==current.form.template) {
                        ChooseMap { template:template.clone(), selected:current.form.map.clone(),
                            on_change:move |choice| setup.write().select_map(choice) }
                    }
                    for reveal in [reveal] {
                      Details { key:"{reveal}", label:if reveal { "Check these options" } else { "More options" }, open:reveal,
                        div { class:"games-fields",
                            TextField { id:"game-key", label:"Game key", required:true,
                                hint:"This stays the same when you rename the game.", value:current.form.key.clone(),
                                error:error("/key"), on_edit:move |value| {
                                    let mut setup = setup.write();
                                    setup.custom_key = true;
                                    setup.form.key = value;
                                } }
                            TextField { id:"game-seed", label:"Seed", required:true, value:current.form.seed.clone(),
                                hint:"Used for generated terrain and bot tests.", error:error("/seed"),
                                on_edit:move |value| setup.write().form.seed = value }
                            Select { id:"game-light-kind", label:"Light", options:light_choices(),
                                value:if current.form.dynamic_light() { "map" } else { "bright" },
                                hint:LIGHT_HINT, on_select:move |value:String| setup.write().form.set_dynamic_light(value=="map") }
                        }
                      }
                    }
                } else {
                    p { "Who plays {current.form.name}?" }
                    if !current.map_name.is_empty() {
                        p { class:"games-note", "Map · {current.map_name}" }
                    }
                    div { class:"games-fields",
                        TextField { id:"game-needed", label:"Players needed", kind:TextKind::Number, required:true,
                            value:current.needed.clone(), error:error("/needed"), hint:"At least {least}",
                            on_edit:move |value| setup.write().needed = value }
                        TextField { id:"game-places", label:"Places per round", kind:TextKind::Number, required:true,
                            value:current.places.clone(), error:error("/places"), hint:"Up to {maximum}",
                            on_edit:move |value| setup.write().places = value }
                    }
                    p { "The countdown starts when enough players join. More can join until all the places are taken."
                        if current.form.values["teams"].get("red").is_some() {
                            " The places are split between the two teams."
                        }
                    }
                    p { class:"games-note",
                        if current.map_name.is_empty() { "Atoll makes the game and its map. " }
                        else { "Atoll makes the game on a copy of the map. " }
                        if tests { "Then bots play it privately, which can take a few minutes. " }
                        "Players can’t join until you open it."
                    }
                    for issue in &problems {
                        if !matches!(issue.path.as_str(),"/needed"|"/places") {
                            p { role:"alert", "{issue.message}" }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn team() -> Template {
        serde_json::from_value(json!({"template":"capture","title":"Capture","summary":"Fight for the hill. Score points.",
            "numbers":[],"values":{"teams":{"blue":4,"red":4}}})).unwrap()
    }

    #[test]
    fn new_game_keeps_the_checked_revision_and_uses_its_player_range() {
        let house = serde_json::from_value(json!({
            "template":"ghost-house","title":"Ghost House","summary":"",
            "numbers":[],"values":{"players":16}
        }))
        .unwrap();
        let pin = json!({"map":"hall","branch":"east","revision":"checked"});
        let mut setup = Setup::new(&house, &[]);
        setup.select_map((
            Selection::Saved(serde_json::from_value(pin.clone()).unwrap()),
            "Hall".into(),
            Some(Players { min: 2, max: 5 }),
        ));
        let (input, minimum) = setup.request().unwrap();
        assert_eq!(input["map"], pin);
        assert_eq!((minimum, input["values"]["players"].as_u64()), (2, Some(5)));
        setup.places = "6".into();
        assert_eq!(setup.request().unwrap_err()[0].path, "/places");
        setup.choose(&team(), &[]);
        assert!(setup.request().unwrap().0.get("map").is_none());
    }

    #[test]
    fn new_game_preserves_name_seed_and_manual_key_across_template_changes() {
        let taken = vec!["capture".to_string()];
        let mut setup = Setup::new(&team(), &taken);
        assert_eq!(setup.form.key, "capture-2");
        setup.name("Hill at Dawn".into(), &taken);
        assert_eq!(setup.form.key, "hill-at-dawn");
        setup.custom_key = true;
        setup.form.key = "capture".into();
        assert_eq!(setup.identity(&taken)[0].path, "/key");
        setup.form.key = "hills".into();
        setup.form.seed = u64::MAX.to_string();
        let other: Template = serde_json::from_value(
            json!({"template":"parkour","title":"Parkour","summary":"Jump.",
            "numbers":[],"values":{"players":8}}),
        )
        .unwrap();
        setup.choose(&other, &taken);
        let (input, minimum) = setup.request().unwrap();
        assert_eq!(minimum, 1);
        assert_eq!(input["key"], "hills");
        assert_eq!(input["name"], "Hill at Dawn");
        assert_eq!(input["seed"], u64::MAX);
        assert_eq!(input["values"]["players"], 8);
    }

    #[test]
    fn team_places_add_up_and_the_countdown_can_always_start() {
        let mut setup = Setup::new(&team(), &[]);
        setup.needed = "3".into();
        setup.places = "7".into();
        let (input, minimum) = setup.request().unwrap();
        assert_eq!(minimum, 3);
        assert_eq!(input["values"]["teams"], json!({"red":4,"blue":3}));
        setup.needed = "8".into();
        assert_eq!(setup.request().unwrap_err()[0].path, "/needed");
        setup.needed = "1".into();
        assert_eq!(setup.request().unwrap_err()[0].path, "/needed");
        setup.places = "17".into();
        assert_eq!(setup.request().unwrap_err()[0].path, "/places");
    }
}
