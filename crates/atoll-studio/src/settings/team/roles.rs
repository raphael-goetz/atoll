//! What each role means, in the words of the person who hands it out. The
//! sentences follow `crates/atoll-auth/src/roles.rs`, and a test compares what
//! they promise with the rights the host reports.
use super::Role;
use atoll_client::Client;
use atoll_types::{AccountId, ApiError, NetworkId, Scope};
use dioxus::prelude::*;
use serde_json::json;

#[derive(Clone, Copy, PartialEq)]
struct Selection {
    network: Option<NetworkId>,
    account: Option<AccountId>,
    global_auditor: bool,
}

async fn available(client: &Client, selection: Selection) -> Result<Vec<Role>, ApiError> {
    let input = json!({"assignable":{"network":selection.network,"account_id":selection.account}});
    let mut roles = crate::control::list::<Role>(client, "role.list", input).await?;
    // A one-network invitation makes an auditor for the installation.
    // Only offer that card if the giver also holds the global rights.
    if selection.global_auditor {
        let all =
            crate::control::list::<Role>(client, "role.list", json!({"assignable":{}})).await?;
        roles.retain(|r| r.name != "duty.audit");
        roles.extend(all.into_iter().filter(|r| r.name == "duty.audit"));
    }
    Ok(roles)
}

/// Keep a previous answer out of the picker as soon as its boundary changes.
/// The role assignment itself is checked again on the host.
pub(super) fn use_offers(
    client: Signal<Client>,
    chosen: &Option<Option<Scope>>,
    account: Option<AccountId>,
    global_auditor: bool,
) -> (Vec<Role>, Option<&'static str>) {
    let selection = chosen.as_ref().and_then(|scope| {
        let network = match scope {
            None => None,
            Some(Scope::Network(id)) => Some(*id),
            Some(_) => return None,
        };
        Some(Selection {
            network,
            account,
            global_auditor,
        })
    });
    let offers = use_resource(use_reactive(
        (&selection,),
        move |(selection,)| async move {
            let selection = selection?;
            Some((selection, available(&client(), selection).await))
        },
    ));
    let Some(selection) = selection else {
        return (vec![], None);
    };
    match offers.read().as_ref().and_then(Option::as_ref) {
        Some((key, result)) if *key == selection => match result {
            Ok(roles) => {
                let note = (!roles.iter().any(|r| r.name == "owner"))
                    .then_some("Ask an Owner about roles you can’t give.");
                (roles.clone(), note)
            }
            Err(_) => (
                vec![],
                Some("Couldn’t load the roles. Close this and try again."),
            ),
        },
        _ => (vec![], Some("Checking which roles you can give…")),
    }
}

/// One role as a card.
#[derive(Clone, PartialEq)]
pub(super) struct Card {
    pub role: String,
    pub title: String,
    pub detail: String,
}

/// What most networks need, in this order. Everything else is one click away.
const FIRST: [&str; 3] = ["moderator", "builder", "admin"];

/// `whole` is a role for the whole installation. Rights about the team, the
/// audit log and backups exist only there, so two sentences differ.
fn describe(role: &str, whole: bool) -> Option<(&'static str, &'static str)> {
    Some(match role {
        "moderator" => (
            "Moderator",
            "Handles reports and appeals, reads the chat, and can kick, mute or ban players, but not forever.",
        ),
        "builder" => (
            "Builder",
            "Changes maps, uploads pictures, models and sounds, and can give players custom items. Somebody else publishes the work.",
        ),
        "admin" if whole => (
            "Administrator",
            "Runs servers and their consoles, maps and content, invites people and makes backups. Doesn’t handle reports.",
        ),
        "admin" => (
            "Administrator",
            "Runs servers and their consoles, maps and content. Doesn’t handle reports.",
        ),
        "supporter" => (
            "Support",
            "Answers players who ask for help and writes notes for the team.",
        ),
        "viewer" => (
            "Viewer",
            "Sees how the network and its servers are doing, and can’t change them.",
        ),
        "developer" => (
            "Developer",
            "Starts, changes and stops servers, reads their files, prepares content and can give players custom items.",
        ),
        "duty.audit" if whole => (
            "Auditor",
            "Reads the log of everything the team does. Can’t change anything in the network.",
        ),
        "duty.audit" => (
            "Auditor",
            "Sees who changed which content and who built what.",
        ),
        "duty.evidence" => (
            "Evidence reviewer",
            "Reads the evidence that was kept for reports.",
        ),
        "duty.sanctions" => (
            "Sanctions",
            "Can kick, mute or ban players, but not forever. Doesn’t see reports.",
        ),
        "duty.privacy" => (
            "Privacy",
            "Exports and erases the data of players. Erasing can’t be undone.",
        ),
        "duty.identity" => (
            "Identity reviewer",
            "Sees which Minecraft account a player uses and its earlier names.",
        ),
        "duty.links" => (
            "Account reviewer",
            "Checks and removes links between players and their Discord accounts.",
        ),
        "duty.social" => (
            "Social moderator",
            "Sees whether a player is online and can hide a player from others.",
        ),
        _ => return None,
    })
}

/// Roles that give nothing to whoever gets them: one is retired, and no
/// operation asks for the right to decide appeals.
pub(super) fn hidden(role: &str) -> bool {
    matches!(role, "integration.discord" | "duty.appeals")
}

/// The roles that can be handed out here, the useful ones first. An owner is
/// made under “Manage access”, where it is a step of its own.
pub(super) fn cards(roles: &[Role], chosen: &Option<Scope>, asked: bool) -> (Vec<Card>, Vec<Card>) {
    let mut first = Vec::new();
    let mut more = Vec::new();
    for role in roles
        .iter()
        .filter(|r| r.name != "owner" && !hidden(&r.name))
    {
        let whole = place(&role.name, chosen, asked).is_none();
        let (title, detail) = match describe(&role.name, whole) {
            Some((title, detail)) => (title.to_owned(), detail.to_owned()),
            None => (
                role.name.replace(['_', '.'], " "),
                format!(
                    "Made for this installation, with {}.",
                    atoll_ui::format_quantity(role.capabilities.len(), "right", "rights")
                ),
            ),
        };
        let card = Card {
            role: role.name.clone(),
            title,
            detail,
        };
        if FIRST.contains(&role.name.as_str()) {
            first.push(card);
        } else {
            more.push(card);
        }
    }
    first.sort_by_key(|card| FIRST.iter().position(|name| *name == card.role));
    (first, more)
}

/// The scope that a role gets. With one network nobody is asked, and every
/// role stays inside it. Only the audit log exists nowhere but in the whole
/// installation, so there an auditor is given that.
pub(super) fn place(role: &str, chosen: &Option<Scope>, asked: bool) -> Option<Scope> {
    if role == "duty.audit" && !asked {
        return None;
    }
    chosen.clone()
}
