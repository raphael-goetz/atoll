//! A new name for a game, apart from its rules.
use atoll_ui::{Button, ButtonVariant, Modal, ModalKind, TextField};
use dioxus::prelude::*;

use super::{
    actions::{Actions, Change},
    form::{self, Template},
    model::Game,
};
use crate::workspace::Session;

#[component]
pub(super) fn RenameDialog(game: Game, template: Template, mut open: Signal<bool>) -> Element {
    let actions = use_context::<Actions>();
    let mut name = use_signal(|| game.name.clone());
    let mut form = game.form();
    form.name = name();
    let input = form.rules_input(&template);
    // Saved rules that need repair belong to the rules, not to this field.
    let error = input
        .as_ref()
        .err()
        .and_then(|problems| form::error_at(problems, "/name"));
    let changed = form.name.trim() != game.name;
    // Without a connection the save is refused, and the typed name is gone.
    let connected = use_context::<Session>().connected();
    let ready = changed && error.is_none() && connected && !actions.busy();
    let save = move |()| {
        if !ready {
            return;
        }
        open.set(false);
        actions.clear();
        match &input {
            Ok(input) => actions.start.call(Change::Save {
                input: input.clone(),
                base: Box::new(game.clone()),
                template: Box::new(template.clone()),
            }),
            Err(_) => actions.rename_blocked(),
        }
    };
    rsx! {
        Modal { id:"game-rename",title:"Rename this game",kind:ModalKind::Form,on_dismiss:move |()| open.set(false),
            actions:rsx! {
                Button { id:"game-rename-save",label:"Rename",variant:ButtonVariant::Primary,disabled:!ready,on_press:save }
            },
            TextField { id:"game-name",label:"Game name",required:true,value:name(),error,
                hint:"The address and /play keep the word they have.",
                on_edit:move |value| name.set(value) }
        }
    }
}
