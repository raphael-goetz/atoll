//! Staff account names require installation-wide access. Keep the network
//! client for every moderation action, including assignment.
use atoll_ui::{Choice, Select, TextField};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, PartialEq, Deserialize)]
pub(crate) struct Account {
    id: String,
    handle: String,
    display_name: String,
    state: String,
}

impl Account {
    fn label(&self) -> String {
        if self.handle == self.display_name || self.display_name.is_empty() {
            self.handle.clone()
        } else {
            format!("{} (@{})", self.display_name, self.handle)
        }
    }
}

pub(crate) fn name(accounts: &[Account], id: &str) -> String {
    accounts
        .iter()
        .find(|a| a.id == id)
        .map_or_else(|| "Staff member".into(), Account::label)
}

pub(crate) fn use_accounts() -> Vec<Account> {
    let workspace = use_context::<crate::workspace::Session>();
    let installation = use_hook(crate::origin_client);
    let list = use_resource(move || {
        let installation = installation.clone();
        async move {
            if workspace
                .catalog
                .read()
                .iter()
                .any(|op| op.name == "account.list")
                && let Some(client) = installation
                && let Ok(rows) = crate::control::list(&client, "account.list", json!({})).await
            {
                return rows;
            }
            Vec::new()
        }
    });
    list.read().clone().unwrap_or_default()
}

#[component]
pub(crate) fn AccountField(
    id: String,
    value: String,
    accounts: Vec<Account>,
    disabled: bool,
    on_edit: EventHandler<String>,
) -> Element {
    let mut choices = vec![Choice::new("", "Choose a staff member")];
    choices.extend(
        accounts
            .iter()
            .filter(|a| a.state == "active" || a.id == value)
            .map(|a| Choice::new(a.id.clone(), a.label())),
    );
    if choices.len() > 1 {
        return rsx! { Select { id, label: "Staff member", value, disabled, options: choices, on_select: on_edit } };
    }
    rsx! {
        details {
            summary { "Technical details" }
            TextField { id, label: "Staff account ID", value, disabled, on_edit,
                hint: "Account names are unavailable. Ask an administrator for the account ID." }
        }
    }
}
