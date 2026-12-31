//! A recipe edits the same document the part author supplies.
mod model;
mod ports;

use std::{collections::BTreeMap, rc::Rc};

use atoll_part::recipe::Recipe;
use atoll_ui::{
    Button, ButtonVariant, Choice, Select,
    page::{ConnectedStep, PageHead, PageLink, StepList},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::index::{Directory, Target};
use super::review::{REPLACE, Request, Review, SAVE};
use crate::workspace::Session;
use model::{File, replace, step};

type Recipes = BTreeMap<String, (String, String)>;

#[derive(Clone)]
struct Draft {
    generation: u64,
    file: Rc<File>,
    value: Value,
    conflict: Option<String>,
}

impl Draft {
    fn open(generation: u64, file: Rc<File>) -> Self {
        Self {
            generation,
            value: file.saved.clone(),
            file,
            conflict: None,
        }
    }

    fn update(&mut self, generation: u64, file: Rc<File>) {
        if self.generation == generation {
            return;
        }
        if self.value == self.file.saved {
            *self = Self::open(generation, file);
            return;
        }
        match file.rebase(&self.file, &self.value) {
            Ok(value) => {
                *self = Self {
                    generation,
                    file,
                    value,
                    conflict: None,
                };
            }
            Err(message) => self.conflict = Some(message),
        }
    }

    fn request(&self, name: &str, whole: bool) -> Result<Request, String> {
        if let Some(message) = &self.conflict {
            return Err(message.clone());
        }
        let doc = self.file.check(&self.value)?;
        let generation = self.generation;
        if whole {
            return Ok(Request {
                operation: SAVE.into(),
                generation,
                input: json!({"id":self.file.owner,"recipe":name,"generation":generation,"document":self.value}),
            });
        }
        // The installer can already replace one inner recipe. Only use
        // this operation when replaying it yields exactly the candidate.
        for item in &doc.steps {
            if step(&self.file.saved, &item.id).is_none_or(|old| old["uses"] == item.uses) {
                continue;
            }
            let mut candidate = self.file.saved.clone();
            replace(&mut candidate, &item.id, item.uses.clone());
            if candidate != self.value {
                break;
            }
            let mut input = json!({"id":self.file.owner,"recipe":name,"step":item.id});
            if step(&self.file.original, &item.id).is_none_or(|old| old["uses"] != item.uses) {
                input["with"] = json!(item.uses);
            }
            return Ok(Request {
                operation: REPLACE.into(),
                generation,
                input,
            });
        }
        Err("You can only replace one step at a time with your current access.".into())
    }
}

fn words(name: &str) -> String {
    let mut label = name.rsplit('.').next().unwrap_or(name).replace('_', " ");
    if let Some(first) = label.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    label
}

impl File {
    fn label(&self, name: &str) -> String {
        self.labels
            .get(name)
            .cloned()
            .unwrap_or_else(|| words(name))
    }
}

pub(super) fn render(
    title: String,
    name: &str,
    generation: u64,
    data: &Value,
    stale: bool,
) -> Element {
    match serde_json::from_value::<File>(data.clone()) {
        Ok(file) => {
            if let Err(message) = file.check(&file.saved) {
                return rsx! { PageHead { title } p { role:"alert", "{message}" } };
            }
            rsx! { Editor { title, name:name.to_owned(), generation, file:Rc::new(file), stale } }
        }
        Err(_) => rsx! { PageHead { title } p { role:"alert", "This recipe couldn’t be read." } },
    }
}

#[component]
fn Editor(title: String, name: String, generation: u64, file: Rc<File>, stale: bool) -> Element {
    let session = use_context::<Session>();
    let directory = use_context::<Directory>();
    let mut recipes = Recipes::new();
    if let Some(network) = session.network
        && let Some(index) = &directory.data.read().value
    {
        for item in &index.items {
            if let Target::Recipe { recipe } = &item.target
                && recipe != &name
            {
                recipes.insert(
                    recipe.clone(),
                    (item.title.clone(), item.route(network).to_string()),
                );
            }
        }
    }
    let recipes = Rc::new(recipes);
    let mut draft = use_signal(|| Draft::open(generation, file.clone()));
    let mut request = use_signal(|| None::<Request>);
    let mut saved = use_signal(|| false);
    use_effect(use_reactive(
        (&generation, &file),
        move |(generation, file)| {
            draft.write().update(generation, file);
        },
    ));
    let state = draft.read();
    let dirty = state.value != state.file.saved;
    crate::kraken::use_edits(dirty, false);
    let allowed = |name| {
        session
            .catalog
            .read()
            .iter()
            .any(|op| op.name == name && op.supports_plan)
    };
    let whole = allowed(SAVE);
    let can_edit = whole || allowed(REPLACE);
    let pending = request.read().is_some();
    let disabled = pending || !can_edit || state.generation != generation || stale;
    let proposal = (dirty && can_edit).then(|| state.request(&name, whole));
    let reason = proposal.as_ref().and_then(|result| result.as_ref().err());
    let change = proposal
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .cloned();
    let changed = state.value != state.file.original;
    let Ok(doc) = serde_json::from_value::<Recipe>(state.value.clone()) else {
        return rsx! { PageHead { title } p { role:"alert", "This recipe couldn’t be read." } };
    };
    let offset = usize::from(doc.on.is_some());
    let removed = state.file.original["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["id"].as_str())
        .filter(|id| step(&state.value, id).is_none())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let reset = file.clone();
    rsx! {
        PageHead { title, summary:rsx! {
            if dirty { "Unsaved changes" }
            else if saved() { "Changes saved" }
            else if changed { "Changed here" }
            else { "As supplied by the part" }
        }, actions:rsx! {
            if can_edit {
                if dirty {
                    Button { label:"Discard changes", variant:ButtonVariant::Quiet, disabled:pending,
                        on_press:move |_| { draft.set(Draft::open(generation, reset.clone())); saved.set(false); } }
                }
                Button { label:"Review changes", variant:ButtonVariant::Game,
                    disabled:disabled || change.is_none() || !session.connected(),
                    on_press:move |_| {
                        if request.peek().is_none() { request.set(change.clone()); }
                    } }
            }
        } }
        if let Some(message) = reason { p { role:"alert", "{message}" } }
        if state.conflict.is_some() {
            p { "Your edits are still here. Copy them before discarding changes to open the updated recipe." }
            details { class:"ui-page-details", summary { "Compare versions" }
                atoll_ui::CodePane { id:"recipe-local", name:"Your edits", language:"JSON",
                    value:format!("{:#}",state.value), on_intent:move |_|{} }
                atoll_ui::CodePane { id:"recipe-latest", name:"Updated recipe", language:"JSON",
                    value:format!("{:#}",file.saved), on_intent:move |_|{} }
            }
        }
        if !can_edit { p { class:"ui-caption", "You can view this recipe but can’t change it." } }
        if !recipes.is_empty() {
            details { class:"ui-page-details", summary { "Choose another recipe" }
                nav { class:"ui-stack", aria_label:"Other recipes",
                    for (id,(label,href)) in recipes.iter() {
                        PageLink { key:"{id}", href:href.clone(), "{label}" }
                    }
                }
            }
        }
        StepList { label:"Recipe steps",
            if let Some(event) = &doc.on {
                ConnectedStep { number:1, sentence:state.file.labels.get(&event.event).cloned()
                    .unwrap_or_else(|| format!("When {} happens", event.event.replace(['.', '_'], " "))) }
            }
            for (position, item) in doc.steps.iter().enumerate() {
                StepEditor { key:"{item.id}", id:item.id.clone(), number:position+offset+1,
                    draft, disabled, whole, recipes:recipes.clone(), outer:name.clone() }
            }
        }
        for id in removed {
            div { key:"{id}", class:"ui-row",
                span { {format!("{} · Removed here",words(&id))} }
                if whole {
                    Button { label:format!("Restore {}",words(&id)), disabled,
                        on_press:move |_| {
                            let mut state = draft.write();
                            let file = state.file.clone();
                            let base = if step(&file.saved,&id).is_some() { &file.saved } else { &file.original };
                            model::restore(&mut state.value,base,&id);
                        } }
                }
            }
        }
        if whole {
            for (port, ty) in &doc.outputs {
                ports::Source { key:"{port}", id:"output", port:port.clone(), ty:ty.clone(), draft, disabled }
            }
        }
        if changed && can_edit {
            details { class:"ui-page-details", summary { "As supplied by the part" }
                div { class:"ui-stack",
                    for row in state.file.original["steps"].as_array().into_iter().flatten() {
                        if let (Some(name),Some(id)) = (row["uses"].as_str(),row["id"].as_str()) {
                            p { strong { {words(id)} " · " } {state.file.label(name)}
                                if let Some(inputs) = row["constants"].as_object() {
                                    for (key,value) in inputs { br {} {format!("{} · {}",words(key),value)} }
                                }
                                for (key,source) in ports::sources(&state.file.original,id) {
                                    br {} {format!("{} · {}",words(key),ports::describe(source))}
                                }
                            }
                        }
                    }
                    Button { label:"Use original recipe", disabled,
                        on_press:move |_| { draft.write().value = file.original.clone(); } }
                }
            }
        }
        if pending {
            Review { request, on_saved:move |_| {
                let mut state = draft.write();
                let value = state.value.clone();
                Rc::make_mut(&mut state.file).saved = value;
                saved.set(true);
            } }
        }
        crate::kraken::LeavePrompt { pending, can_save:false, action:"Review changes", on_save:move |_| {} }
    }
}

#[component]
fn StepEditor(
    id: String,
    number: usize,
    mut draft: Signal<Draft>,
    disabled: bool,
    whole: bool,
    recipes: Option<Rc<Recipes>>,
    #[props(default)] outer: String,
) -> Element {
    let state = draft.read();
    let file = &state.file;
    let Some(row) = step(&state.value, &id) else {
        return rsx! {};
    };
    let Some(name) = row["uses"].as_str() else {
        return rsx! {};
    };
    let original = step(&file.original, &id);
    let base = original.and_then(|row| row["uses"].as_str());
    let changed = original != Some(row)
        || ports::sources(&state.value, &id) != ports::sources(&file.original, &id);
    let title = file.label(name);
    let sentence = file.labels.get(name).cloned().unwrap_or_else(|| {
        let label = words(&id);
        if label == title {
            format!("Run {title}.")
        } else {
            format!("{label} using {title}.")
        }
    });
    let options = file
        .choices(name)
        .filter(|candidate| {
            candidate.as_str() != outer
                && (whole
                    || candidate.as_str() == name
                    || base == Some(candidate.as_str())
                    || recipes
                        .as_ref()
                        .is_some_and(|all| all.contains_key(*candidate)))
        })
        .map(|name| {
            Choice::new(
                name,
                recipes
                    .as_ref()
                    .and_then(|all| all.get(name))
                    .map_or_else(|| file.label(name), |(label, _)| label.clone()),
            )
        })
        .collect::<Vec<_>>();
    let choose = id.clone();
    let remove = id.clone();
    let reset = id.clone();
    let original_name = base.map(str::to_owned);
    let detail = base
        .filter(|base| *base != name)
        .map(|base| format!("The part uses {}.", file.label(base)));
    rsx! {
        ConnectedStep { number, sentence, detail, status:changed.then(|| "Changed here".to_owned()),
            if let Some((label,href)) = recipes.as_ref().and_then(|all|all.get(name)) {
                PageLink { href:href.clone(), "Open recipe · {label}" }
            }
            if options.len() > 1 {
                Select { id:format!("step-{id}-kind"), label:"Use this step", value:name.to_owned(), options, disabled,
                    on_select:move |next| replace(&mut draft.write().value, &choose, next) }
            }
            if let Some(signature) = file.signatures.get(name) {
                for (port, ty) in &signature.inputs {
                    ports::Source { key:"{port}", id:id.clone(), port:port.clone(), ty:ty.clone(),
                        draft, disabled:disabled || !whole }
                }
            }
            div { class:"ui-row",
                if base.is_some_and(|base| base != name) {
                    Button { label:"Use original step", disabled, on_press:move |_| {
                        if let Some(name) = original_name.clone() { replace(&mut draft.write().value, &reset, name); }
                    } }
                }
                if whole {
                    Button { label:"Remove step", variant:ButtonVariant::Quiet, disabled,
                        on_press:move |_| model::remove(&mut draft.write().value, &remove) }
                }
            }
            details { class:"ui-page-details", summary { "Connections" }
                code { "{id} · {name}" }
                for wire in state.value["connections"].as_array().into_iter().flatten() {
                    if wire["from"].as_str().is_some_and(|from| from.starts_with(&format!("{id}."))) {
                        p { {format!("{} → {}", wire["from"].as_str().unwrap_or_default(), wire["to"].as_str().unwrap_or_default())} }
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

    #[test]
    fn a_conflicting_update_keeps_the_local_copy_and_blocks_both_save_paths() {
        let doc = json!({"version":1,"inputs":{},"outputs":{},"connections":[],
            "steps":[{"id":"check","uses":"rules.before"}]});
        let signature = json!({"inputs":{},"outputs":{}});
        let mut file: File = serde_json::from_value(json!({
            "owner":"game.rules","saved":doc,"original":doc,
            "signatures":{"rules.before":signature,"rules.mine":signature,"rules.theirs":signature}
        }))
        .unwrap();
        let mut draft = Draft::open(3, Rc::new(file.clone()));
        replace(&mut draft.value, "check", "rules.mine".into());
        let local = draft.value.clone();
        replace(&mut file.saved, "check", "rules.theirs".into());
        let latest = Rc::new(file);
        draft.update(4, latest.clone());
        assert_eq!(draft.value, local);
        assert!(draft.conflict.as_ref().unwrap().contains("check"));
        assert!(draft.request("rules.round", true).is_err());
        assert!(draft.request("rules.round", false).is_err());
        let reset = Draft::open(4, latest);
        assert_eq!(reset.value["steps"][0]["uses"], "rules.theirs");
        assert!(reset.conflict.is_none());
    }

    #[test]
    fn saving_or_resetting_a_single_step_cannot_drop_other_changes() {
        let doc = json!({
            "version":1,"inputs":{},"outputs":{},
            "steps":[{"id":"check","uses":"rules.before"}],"connections":[]
        });
        let signature = json!({"inputs":{},"outputs":{}});
        let file: File = serde_json::from_value(json!({
            "owner":"game.rules", "saved":doc,"original":doc,
            "signatures":{"rules.before":signature,"rules.after":signature}
        }))
        .unwrap();
        let mut draft = Draft::open(4, Rc::new(file));
        replace(&mut draft.value, "check", "rules.after".into());
        let request = draft.request("rules.round", false).unwrap();
        assert_eq!(request.operation, REPLACE);
        assert_eq!(
            request.input,
            json!({
                "id":"game.rules","step":"check","recipe":"rules.round","with":"rules.after"
            })
        );
        let whole = draft.request("rules.round", true).unwrap();
        assert_eq!(whole.input["generation"], 4);
        assert_eq!(whole.input["document"], draft.value);
        Rc::make_mut(&mut draft.file).saved = draft.value.clone();
        draft.value = doc;
        assert!(
            draft
                .request("rules.round", false)
                .unwrap()
                .input
                .get("with")
                .is_none()
        );
        draft.value["version"] = json!(2);
        assert!(draft.request("rules.round", false).is_err());
    }
}
