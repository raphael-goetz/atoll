//! Permission-filtered palette entries owned by a mounted page. Register a
//! link or open a workflow. Mutations still require their normal plan review.
//! Nothing here outlives the current network session or enters browser storage.
use std::collections::BTreeMap;

use atoll_ui::{Command, CommandIntent, Glyph};
use dioxus::prelude::*;

mod feedback;
pub use feedback::Feedback;
pub(crate) use feedback::{Receipts, provide_feedback};

/// A workflow the current session may start.
#[derive(Clone, PartialEq)]
pub struct Action {
    /// Verb and target shown in the palette.
    pub name: String,
    /// Extra terms used for searching.
    pub words: String,
    /// Pictogram for this kind of action.
    pub icon: Glyph,
    /// Route or locally owned handler.
    pub target: Target,
}

/// Where to take the user after selection.
#[derive(Clone, PartialEq)]
pub enum Target {
    /// Routed through the shell's draft guard.
    Address(String),
    /// Starts a local interaction, for example opening a form.
    Callback(EventHandler<()>),
}

impl Action {
    /// Register a destination without creating a callback.
    pub fn link(
        name: impl Into<String>,
        words: impl Into<String>,
        icon: Glyph,
        href: impl ToString,
    ) -> Self {
        Self {
            name: name.into(),
            words: words.into(),
            icon,
            target: Target::Address(href.to_string()),
        }
    }

    /// Register a workflow owned by the mounted page.
    pub fn callback(
        name: impl Into<String>,
        words: impl Into<String>,
        icon: Glyph,
        run: EventHandler<()>,
    ) -> Self {
        Self {
            name: name.into(),
            words: words.into(),
            icon,
            target: Target::Callback(run),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Registry(Signal<BTreeMap<usize, Vec<Action>>>);

pub(crate) fn use_registry() -> Registry {
    use_context_provider(|| Registry(Signal::new(BTreeMap::new())))
}

/// Call once per component with its current permitted actions. A list can
/// change while the page is open. Dropping the owner removes its callbacks.
pub fn use_actions(actions: Vec<Action>) {
    let registry = try_consume_context::<Registry>();
    let owner = dioxus::core::current_scope_id().0;
    use_effect(use_reactive((&actions,), move |(actions,)| {
        if let Some(Registry(mut entries)) = registry {
            entries.write().insert(owner, actions);
        }
    }));
    use_drop(move || {
        if let Some(Registry(mut entries)) = registry
            && let Ok(mut entries) = entries.try_write()
        {
            entries.remove(&owner);
        }
    });
}

impl Registry {
    pub(crate) fn commands(self) -> Vec<Command> {
        self.0
            .read()
            .iter()
            .flat_map(|(owner, actions)| {
                actions
                    .iter()
                    .enumerate()
                    .map(move |(index, action)| Command {
                        id: format!("action-{owner}-{index}"),
                        group: "Do".into(),
                        label: action.name.clone(),
                        context: action.words.clone(),
                        icon: action.icon,
                        shortcut: None,
                        intent: match &action.target {
                            Target::Address(path) => CommandIntent::Navigate(path.clone()),
                            Target::Callback(_) => CommandIntent::Action {
                                owner: *owner,
                                index,
                                name: action.name.clone(),
                            },
                        },
                    })
            })
            .collect()
    }

    pub(crate) fn dispatch(self, owner: usize, index: usize, name: &str) {
        let action = self
            .0
            .peek()
            .get(&owner)
            .and_then(|list| list.get(index))
            .cloned();
        if let Some(Action {
            name: current,
            target: Target::Callback(call),
            ..
        }) = action
            && current == name
        {
            call.call(());
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_or_unmounted_workflow_cannot_be_invoked() {
        let mut dom = VirtualDom::new(|| {
            let Registry(mut entries) = use_registry();
            let registry = Registry(entries);
            let mut called = use_signal(|| 0u32);
            let callback = use_callback(move |()| called += 1);
            use_hook(move || {
                let action = Action::callback("New item", "create", Glyph::Plus, callback);
                entries.write().insert(1, vec![action]);
                registry.dispatch(1, 0, "Previous item");
                assert_eq!(*called.peek(), 0);
                registry.dispatch(1, 0, "New item");
                entries.write().remove(&1);
                registry.dispatch(1, 0, "New item");
            });
            rsx! { output { "{called}" } }
        });
        dom.rebuild_in_place();
        assert_eq!(dioxus::ssr::render(&dom), "<output>1</output>");
    }
}
