//! What an NPC says, as a conversation. The type stores a list of steps with
//! names; a person sees boxes of text and the answers that lead on.

use std::collections::BTreeSet;

use atoll_ui::{Button, ButtonVariant, Choice, ControlSize, Glyph};
use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::kraken::editor::{
    controls::{ActionField, Rows, TextBox, action::sentence, text as words},
    fields::Form,
};

/// The host ends each branch after this many steps.
const DEEPEST: usize = 16;

/// The field with the name of a step.
const KEY: &str = "id";

fn steps(document: &Value) -> &[Value] {
    document["dialogue"].as_array().map_or(&[], Vec::as_slice)
}

fn find(steps: &[Value], id: &Value) -> Option<usize> {
    id.as_str()?;
    steps.iter().position(|step| step["id"] == *id)
}

fn answers(step: &Value) -> &[Value] {
    step["choices"].as_array().map_or(&[], Vec::as_slice)
}

/// A step, its depth, and the step and answer that lead there.
type Reached = (usize, usize, Option<(usize, usize)>);

/// Every step in the order in which players can reach it. A damaged entry can
/// have loose steps; they come last, so that nothing is hidden.
fn order(steps: &[Value]) -> Vec<Reached> {
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    let mut open = vec![(0, 0, None)];
    while let Some((at, depth, from)) = open.pop() {
        let Some(step) = steps.get(at).filter(|_| seen.insert(at)) else {
            continue;
        };
        order.push((at, depth, from));
        for (index, answer) in answers(step).iter().enumerate().rev() {
            if let Some(next) = find(steps, &answer["next"]) {
                open.push((next, depth + 1, Some((at, index))));
            }
        }
    }
    order.extend(
        (0..steps.len())
            .filter(|at| !seen.contains(at))
            .map(|at| (at, 0, None)),
    );
    order
}

/// Take a step away with everything that only follows from it.
fn cut(steps: &mut Vec<Value>, id: &Value) {
    let mut gone = vec![id.clone()];
    while let Some(id) = gone.pop() {
        if let Some(at) = find(steps, &id).filter(|at| *at != 0) {
            let step = steps.remove(at);
            gone.extend(answers(&step).iter().map(|answer| answer["next"].clone()));
        }
    }
}

/// A new last step for an answer. Its name is only for the program.
fn grow(document: &Value, steps: &mut Vec<Value>) -> Value {
    let mut number = steps.len() + 1;
    let id = loop {
        let id = json!(format!("step_{number}"));
        if find(steps, &id).is_none() {
            break id;
        }
        number += 1;
    };
    steps.push(json!({"id":id,"text":words::fresh(document,"…"),"choices":[]}));
    id
}

/// A new answer leads on, because an answer that does nothing cannot exist.
fn add_answer(document: &Value, step: usize) -> Value {
    let mut steps = steps(document).to_vec();
    let next = grow(document, &mut steps);
    if let Some(step) = steps.get_mut(step) {
        if !step["choices"].is_array() {
            step["choices"] = json!([]);
        }
        if let Some(choices) = step["choices"].as_array_mut() {
            choices.push(
                json!({"label":words::fresh(document,"Tell me more"),"next":next,"action":null}),
            );
        }
    }
    Value::Array(steps)
}

fn remove_answer(document: &Value, step: usize, answer: usize) -> Value {
    let mut steps = steps(document).to_vec();
    let next = steps[step]["choices"][answer]["next"].clone();
    if let Some(choices) = steps[step]["choices"].as_array_mut() {
        choices.remove(answer);
    }
    cut(&mut steps, &next);
    Value::Array(steps)
}

/// Let an answer lead on, or let it do something. Steps that only followed
/// from it go away with it; undo brings them back.
fn change_answer(document: &Value, step: usize, answer: usize, action: Option<Value>) -> Value {
    let mut steps = steps(document).to_vec();
    let next = steps[step]["choices"][answer]["next"].clone();
    match action {
        Some(action) => {
            steps[step]["choices"][answer]["next"] = Value::Null;
            steps[step]["choices"][answer]["action"] = action;
            cut(&mut steps, &next);
        }
        None if find(&steps, &next).is_none() => {
            let next = grow(document, &mut steps);
            steps[step]["choices"][answer]["next"] = next;
            steps[step]["choices"][answer]["action"] = Value::Null;
        }
        None => {}
    }
    Value::Array(steps)
}

/// What to call a step in a sentence.
pub(super) fn step_name(document: &Value, at: usize) -> String {
    let steps = steps(document);
    let from = order(steps)
        .into_iter()
        .find(|row| row.0 == at)
        .and_then(|row| row.2);
    match from {
        Some((step, answer)) => {
            let label = &answers(&steps[step])[answer]["label"]["packaged"];
            format!(
                "After “{}”",
                words::plain(label.as_str().unwrap_or_default())
            )
        }
        None => "What they say first".into(),
    }
}

#[component]
pub(super) fn Talk(form: Form) -> Element {
    let mut chosen = use_signal(|| 0_usize);
    let mut body = form.body;
    let document = body.read().payload.clone();
    let steps = steps(&document).to_vec();
    let rows = order(&steps);
    let open = chosen().min(steps.len().saturating_sub(1));
    let on_click = document["on_click"].is_object();
    let said = |path: String| words::shown(&form, &path);
    let change = |at: usize| {
        let text = said(format!("/dialogue/{at}/text"));
        format!("Change: {}", words::plain(&text))
    };
    rsx! {
        section { class:"ce-talk k-stack", aria_label:"What they say",
            h4 { "What they say" }
            if on_click {
                p { class:"ui-field-help", "Players do not see this now, because a click does something else." }
            }
            for (at,depth,from) in rows {
                div { key:"{steps[at][KEY]}", class:"ce-step", "data-depth":"{depth.min(4)}", "data-open":(at==open).to_string(),
                    if from.is_some() || at != 0 { h5 { "{step_name(&document,at)}" } }
                    if at == open {
                        Step { form:form.clone(), at, deep:depth+1>=DEEPEST, on_open:move |at|chosen.set(at) }
                    } else {
                        button { id:"kr-step-{at}", class:"ce-bubble", r#type:"button", aria_label:change(at),
                            onclick:move |_|chosen.set(at),
                            {words::drawn(&said(format!("/dialogue/{at}/text")))} }
                        for (index,answer) in answers(&steps[at]).iter().enumerate() {
                            p { key:"{index}", class:"ce-answer",
                                span { {words::drawn(&said(format!("/dialogue/{at}/choices/{index}/label")))} }
                                span { class:"ui-field-help",
                                    if answer["next"].is_string() { "goes on below" } else { {sentence(&form,&answer["action"])} } }
                            }
                        }
                    }
                }
            }
            if steps.is_empty() {
                Button { label:"Let them say something", size:ControlSize::Small, on_press:move |_| {
                    let hello = json!([{"id":"hello","text":words::fresh(&body.peek().payload,"Hello!"),"choices":[]}]);
                    body.write().set("/dialogue",hello);
                } }
            }
        }
    }
}

/// The step that somebody works on: its text and its answers.
#[component]
fn Step(form: Form, at: usize, deep: bool, on_open: EventHandler<usize>) -> Element {
    let mut body = form.body;
    let document = body.read().payload.clone();
    let all = steps(&document);
    let Some(step) = all.get(at) else {
        return rsx! {};
    };
    let list = answers(step).to_vec();
    let names = list
        .iter()
        .map(|answer| {
            let label = answer["label"]["packaged"].as_str().unwrap_or_default();
            format!("the answer “{}”", words::plain(label))
        })
        .collect::<Vec<_>>();
    let path = format!("/dialogue/{at}/choices");
    let row = {
        let (form, path) = (form.clone(), path.clone());
        use_callback(move |index: usize| {
            rsx! { Answer { form:form.clone(), path:format!("{path}/{index}"), at, index, deep, on_open } }
        })
    };
    let remove = use_callback(move |index: usize| {
        let next = remove_answer(&body.peek().payload, at, index);
        body.write().set("/dialogue", next);
    });
    rsx! {
        TextBox { form:form.clone(), path:format!("/dialogue/{at}/text"), label:"They say" }
        if !list.is_empty() {
            Rows { form:form.clone(), path, names, row, on_remove:remove }
        }
        div { class:"ui-row",
            if list.len() < 8 && !deep && all.len() < 64 {
                Button { id:"kr-add-answer", label:"Answer", icon:Glyph::Plus, size:ControlSize::Small, variant:ButtonVariant::Quiet,
                    on_press:move |_| {
                        let next = add_answer(&body.peek().payload,at);
                        body.write().set("/dialogue",next);
                    } }
            }
            if list.is_empty() { span { class:"ui-field-help", "The talk ends here." } }
        }
    }
}

#[component]
fn Answer(
    form: Form,
    path: String,
    at: usize,
    index: usize,
    deep: bool,
    on_open: EventHandler<usize>,
) -> Element {
    let mut body = form.body;
    let document = body.read().payload.clone();
    let answer = document.pointer(&path).cloned().unwrap_or_default();
    let next = find(steps(&document), &answer["next"]);
    let mut others = Vec::new();
    if !deep || next.is_some() {
        others.push(Choice::new("next", "The talk goes on"));
    }
    let write = use_callback(move |(choice, action): (String, Value)| {
        let action = (choice != "next").then_some(action);
        let next = change_answer(&body.peek().payload, at, index, action);
        body.write().set("/dialogue", next);
        true
    });
    rsx! {
        TextBox { form:form.clone(), path:format!("{path}/label"), label:"Answer", rows:1 }
        ActionField { form:form.clone(), path:format!("{path}/action"), label:"What it does", others,
            other:next.map(|_|"next".to_owned()), on_kind:write }
        if let Some(next) = next {
            Button { id:"kr-open-step-{next}", label:"Go on with what they say then", size:ControlSize::Small, variant:ButtonVariant::Quiet,
                on_press:move |_| on_open.call(next) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document() -> Value {
        super::super::super::start("atoll.npc", "Guide").unwrap()
    }

    fn write(document: &mut Value, steps: Value) {
        document["dialogue"] = steps;
    }

    #[test]
    fn answers_lead_on_and_take_their_steps_away_with_them() {
        let mut npc = document();
        let next = add_answer(&npc, 0);
        write(&mut npc, next);
        let next = add_answer(&npc, 1);
        write(&mut npc, next);
        let next = add_answer(&npc, 0);
        write(&mut npc, next);
        assert_eq!(steps(&npc).len(), 4);
        // The first branch comes before the second one.
        let reached = order(steps(&npc));
        assert_eq!(
            reached.iter().map(|row| (row.0, row.1)).collect::<Vec<_>>(),
            [(0, 0), (1, 1), (2, 2), (3, 1)]
        );
        assert_eq!(step_name(&npc, 0), "What they say first");
        assert_eq!(step_name(&npc, 2), "After “Tell me more”");
        // The names stay different after one is gone.
        let menu = json!({"kind":"open_menu","menu":"cnt_1"});
        let next = change_answer(&npc, 0, 0, Some(menu.clone()));
        write(&mut npc, next);
        assert_eq!(steps(&npc).len(), 2);
        assert_eq!(npc["dialogue"][0]["choices"][0]["action"], menu);
        assert_eq!(npc["dialogue"][0]["choices"][0]["next"], Value::Null);
        let next = change_answer(&npc, 0, 0, None);
        write(&mut npc, next);
        let ids = steps(&npc)
            .iter()
            .map(|step| step["id"].to_string())
            .collect::<BTreeSet<_>>();
        assert_eq!(ids.len(), 3);
        assert_eq!(npc["dialogue"][0]["choices"][0]["action"], Value::Null);
        let next = remove_answer(&npc, 0, 1);
        write(&mut npc, next);
        assert_eq!(steps(&npc).len(), 2);
    }

    #[test]
    fn a_loose_step_is_still_there_to_see() {
        let mut npc = document();
        npc["dialogue"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"lost","text":{"packaged":"?"},"choices":[]}));
        assert_eq!(order(steps(&npc)).len(), 2);
        npc["dialogue"][0]["choices"] =
            json!([{"label":{"packaged":"Again"},"next":"hello","action":null}]);
        assert_eq!(order(steps(&npc)).len(), 2);
    }
}
