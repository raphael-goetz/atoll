//! Installation readers can see the full roster. Pickers use only eligible
//! display names from the network client that will perform the action.
use atoll_client::Client;
use atoll_types::ApiError;
use atoll_ui::{Choice, Select};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

const LIST: &str = "account.list";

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

/// How a sentence calls this account, if the caller may know it. The client
/// must not be limited to a network.
pub(crate) async fn called(client: &Client, id: &str) -> Option<String> {
    if listed(client).await != Ok(true) {
        return None;
    }
    let rows: Vec<Account> = crate::control::list(client, LIST, json!({})).await.ok()?;
    let account = rows.into_iter().find(|account| account.id == id)?;
    Some(if account.display_name.is_empty() {
        account.handle
    } else {
        account.display_name
    })
}

pub(crate) fn name(accounts: &[Account], id: &str) -> String {
    accounts
        .iter()
        .find(|a| a.id == id)
        .map_or_else(|| "Staff member".into(), Account::label)
}

/// The name, where this account may read it.
pub(crate) fn person(accounts: &[Account], id: &str) -> Option<String> {
    accounts.iter().find(|a| a.id == id).map(Account::label)
}

/// "Sam has this". The one line about who works on something. A person who
/// works alone does not need it.
pub(crate) fn has(accounts: &[Account], id: &str, mine: bool) -> Option<String> {
    if alone(accounts) {
        return None;
    }
    if mine {
        return Some("You have this".into());
    }
    let who = person(accounts, id).unwrap_or_else(|| "Somebody from the team".into());
    Some(format!("{who} has this"))
}

/// Whether nobody else could answer. Without the right to read the accounts
/// Studio does not know, so it speaks of a team.
pub(crate) fn alone(accounts: &[Account]) -> bool {
    accounts.iter().filter(|a| a.state == "active").count() == 1
}

#[derive(Clone, Copy)]
struct Shared(Resource<Vec<Account>>);

/// One read for the whole desk. Its list, a panel and an answer all show who
/// decided something.
pub(super) fn share() {
    let list = use_list();
    use_context_provider(|| Shared(list));
}

pub(crate) fn use_accounts() -> Vec<Account> {
    let list = match use_hook(try_consume_context::<Shared>) {
        Some(Shared(list)) => list,
        None => use_list(),
    };
    list.read().clone().unwrap_or_default()
}

/// Whether this account may read who is on the team. The operations of a
/// network never include it, so ask the installation. It lists its operations
/// in name order: stop where this one would stand.
pub(crate) async fn listed(client: &Client) -> Result<bool, ApiError> {
    let mut cursor = None;
    loop {
        let page =
            crate::live::reads::patient(async || client.discover_page(cursor.as_ref()).await)
                .await?;
        if page.items.iter().any(|op| op.name == LIST) {
            return Ok(true);
        }
        if page.next_cursor.is_none()
            || page.next_cursor == cursor
            || page.items.iter().any(|op| op.name.as_str() > LIST)
        {
            return Ok(false);
        }
        cursor = page.next_cursor;
    }
}

fn use_list() -> Resource<Vec<Account>> {
    let installation = use_hook(crate::origin_client);
    use_resource(move || {
        let installation = installation.clone();
        async move {
            if let Some(client) = installation
                && listed(&client).await == Ok(true)
                && let Ok(rows) = crate::control::list(&client, LIST, json!({})).await
            {
                return rows;
            }
            Vec::new()
        }
    })
}

/// A choice in a scoped action. No sign-in name or other account data.
#[derive(Clone, PartialEq, Deserialize)]
pub(crate) struct Recipient {
    pub id: String,
    pub display_name: String,
}

pub(super) fn recipient_name(people: &[Recipient], id: &str) -> String {
    people
        .iter()
        .find(|p| p.id == id)
        .map_or_else(|| "Staff member".into(), |p| p.display_name.clone())
}

pub(super) async fn recipients(
    client: &Client,
    operation: &str,
) -> Result<Vec<Recipient>, ApiError> {
    let mut list = crate::control::list::<Recipient>(client, operation, json!({})).await?;
    list.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    for group in list.chunk_by_mut(|a, b| a.display_name == b.display_name) {
        if group.len() > 1 {
            for person in group {
                // Distinguish equal names in the picker and in the review
                // without ever substituting a private sign-in name.
                let suffix = person
                    .id
                    .get(person.id.len().saturating_sub(6)..)
                    .unwrap_or_default();
                person.display_name.push_str(" · ");
                person.display_name.push_str(suffix);
            }
        }
    }
    Ok(list)
}

#[component]
pub(super) fn AccountField(
    id: String,
    value: String,
    accounts: Vec<Recipient>,
    disabled: bool,
    on_edit: EventHandler<String>,
) -> Element {
    let mut choices = vec![Choice::new("", "Choose a staff member")];
    for person in accounts {
        choices.push(Choice::new(person.id, person.display_name));
    }
    rsx! {
        Select { id, label: "Staff member", value, disabled, options: choices, on_select: on_edit }
    }
}
