//! A local sign-in and a role assignment are two independent, reviewed
//! actions. A partial setup leaves an account with no rights.
mod tokens;

use super::change::{Change, Save};
use super::kept::{RefreshNotice, use_kept};
use crate::{
    instances::{failure, read},
    workspace::Session,
};
use atoll_client::Client;
use atoll_types::{AccountId, NetworkId, Scope, Timestamp};
use atoll_ui::{
    Button, ButtonVariant, Choice, DropdownMenu, MenuItem, ReadState, Select, TextField, TextKind,
    page::{Ago, Details, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, Clone, PartialEq)]
struct Account {
    id: AccountId,
    display_name: String,
    handle: String,
    state: String,
    last_login: Option<Timestamp>,
    assignments: Vec<Assignment>,
}

#[derive(Deserialize, Clone, PartialEq)]
struct Assignment {
    role: String,
    scope: Option<Scope>,
}

#[derive(Deserialize, Clone, PartialEq)]
struct Role {
    name: String,
    capabilities: Vec<String>,
}

fn role_words(role: &str) -> String {
    match role {
        "owner" => "Owner",
        "admin" => "Administrator · manages servers, content and staff",
        "viewer" => "Viewer · checks network and server status",
        "supporter" => "Support · answers players and writes notes",
        "moderator" => "Moderator · handles reports and sanctions",
        "builder" => "Builder · edits maps and content",
        "developer" => "Developer · edits servers, files and content",
        "duty.audit" => "Auditor · reviews staff activity and changes",
        "duty.evidence" => "Evidence reviewer · reads preserved evidence",
        "duty.sanctions" => "Sanctions · applies penalties to players",
        "duty.appeals" => "Player appeals · decisions also require permission to apply penalties",
        "duty.privacy" => "Privacy · exports and erases player data",
        "duty.identity" => "Identity reviewer · checks player identities",
        "duty.links" => "Account reviewer · checks linked players",
        "duty.social" => "Social moderator · reviews social interactions",
        "integration.discord" => "Retired Discord integration",
        other => return other.replace(['_', '.'], " "),
    }
    .into()
}

fn owner(person: &Account) -> bool {
    person.state == "active"
        && person
            .assignments
            .iter()
            .any(|a| a.role == "owner" && a.scope.is_none())
}

// A restored cookie carries no display handle in Studio. In that case
// anyone with installation-wide account access could be the current caller.
// Never infer identity from account order, display names or login times.
fn may_remove(person: &Account, signed_in: Option<&str>, owners: usize, roles: &[Role]) -> bool {
    if person.state != "active" || (owner(person) && owners <= 1) {
        return false;
    }
    if let Some(handle) = signed_in {
        return !person.handle.eq_ignore_ascii_case(handle);
    }
    !person.assignments.iter().any(|a| {
        a.scope.is_none()
            && roles
                .iter()
                .find(|r| r.name == a.role)
                .is_none_or(|role| role.capabilities.iter().any(|cap| cap == "auth.admin"))
    })
}

fn rights(assignment: &Assignment, location: &str) -> String {
    let place = if assignment.scope.is_none() {
        "all networks"
    } else {
        location
    };
    if assignment.role == "owner" {
        format!("May do everything, in {place}.")
    } else {
        format!("{} in {place}.", role_words(&assignment.role))
    }
}

fn directory(session: Session) -> Vec<crate::networks::Network> {
    match &*session.networks.read() {
        ReadState::Ready(list) | ReadState::Stale { data: list, .. } => list.clone(),
        _ => vec![],
    }
}

fn scope_name(scope: &Option<Scope>, session: Session) -> String {
    match scope {
        None => "All networks".into(),
        Some(Scope::Network(id)) => directory(session)
            .into_iter()
            .find(|n| n.id == *id)
            .map(|n| n.name)
            .unwrap_or_else(|| "One network".into()),
        Some(Scope::Group(_)) => "One server".into(),
        Some(Scope::Namespace(name)) => format!("Content in {name}"),
    }
}

// An empty or invalid selection must never silently become installation-wide.
fn boundary(selected: &str) -> Option<Option<Scope>> {
    if selected == "all" {
        return Some(None);
    }
    Some(Some(Scope::Network(selected.parse::<NetworkId>().ok()?)))
}

#[component]
fn Boundary(id: String, mut value: Signal<String>) -> Element {
    let session = use_context::<Session>();
    let mut options = vec![
        Choice::new("", "Choose where"),
        Choice::new("all", "All networks"),
    ];
    options.extend(
        directory(session)
            .into_iter()
            .map(|n| Choice::new(n.id.to_string(), n.name)),
    );
    rsx! {
        Select { id, label:"Where", value:value(), options, required:true, on_select:move |v| value.set(v) }
    }
}

fn assign(person: &Account, assignment: &Assignment, where_: String, remove: bool) -> Change {
    let action = if remove { "Remove role" } else { "Give role" };
    Change {
        op: "role.assign",
        action: action.into(),
        summary: format!(
            "{} {} for {} in {where_}.",
            if remove { "Remove" } else { "Grant" },
            role_words(&assignment.role),
            person.display_name
        ),
        input: json!({"account_id":person.id,"role":assignment.role,"scope":assignment.scope,"remove":remove}),
        destructive: remove,
    }
}

#[component]
pub(super) fn Team(client: Signal<Client>, accounts: bool, tokens: bool, staff: bool) -> Element {
    rsx! {
        if accounts { People { client } }
        if staff {
            Details { label:"Staff and limits",
                crate::support::StaffDirectory {}
            }
        }
        if tokens { Details { label:"Tokens for programs", tokens::Programs { client } } }
    }
}

#[component]
fn People(client: Signal<Client>) -> Element {
    let session = use_context::<Session>();
    let signed_in = use_context::<Signal<crate::auth::SignedIn>>()().0;
    let (mut people, people_since) = use_kept(move || async move {
        read::<Vec<Account>>(&client(), "account.list", &json!({})).await
    });
    let (mut roles, roles_since) =
        use_kept(
            move || async move { read::<Vec<Role>>(&client(), "role.list", &json!({})).await },
        );
    let mut invite = use_signal(|| false);
    let request = use_signal(|| None::<Change>);
    let mut message = use_signal(String::new);
    let rows = people.read();
    let role_list = roles.read();
    let items = match rows.as_ref() {
        None => return rsx! {Waiting { what:"People who can sign in" }},
        Some(Err(e)) => {
            return rsx! {p { role:"alert", {failure(e)} } Button { label:"Try again", on_press:move |_|people.restart() }};
        }
        Some(Ok(items)) => items,
    };
    let active = items
        .iter()
        .filter(|a| a.state == "active")
        .collect::<Vec<_>>();
    let options = role_list
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .cloned()
        .unwrap_or_default();
    let owners = active.iter().filter(|a| owner(a)).count();
    let stale = people_since().is_some() || roles_since().is_some();
    let inviting = request
        .read()
        .as_ref()
        .is_some_and(|c| c.op == "account.create");
    rsx! {
        RefreshNotice { since:if people_since().is_some() {people_since} else {roles_since} }
        if stale {
            Button { label:"Try again", on_press:move |_| {
                if people_since().is_some() { people.restart(); }
                if roles_since().is_some() { roles.restart(); }
            } }
        }
        if !message.read().is_empty() { p { role:"status", "{message}" } }
        if invite() {
            Invite { request, on_back:move |_|invite.set(false) }
        } else {
            div { class:"ui-row settings-heading",
                h3 { "People who can sign in" }
                Button { id:"team-invite", label:"Invite somebody", variant:ButtonVariant::Game,
                    disabled:!session.connected(), on_press:move |_| {message.set(String::new());invite.set(true);} }
            }
            if let Some(Err(e)) = role_list.as_ref() {
                p {role:"alert","Couldn’t load roles. " {failure(e)}}
                Button {label:"Try again", on_press:move |_|roles.restart()}
            }
            if active.is_empty() { p { "Invite somebody to give them a local sign-in." } }
            for account in active.iter() {
                Person { key:"{account.id}", person:(*account).clone(), roles:options.clone(), request,
                    may_remove:!stale && may_remove(account,signed_in.as_deref(),owners,&options) }
            }
            if items.len() > active.len() {
                Details { label:"Disabled sign-ins",
                    for account in items.iter().filter(|a|a.state=="disabled") {
                        p { "{account.display_name} · {account.handle}" }
                    }
                }
            }
        }
        if request.read().is_some() {
            Save { client, request, on_saved:move |_| {
                message.set(if inviting { "Sign-in created. Give this person a role below to grant access." } else { "Access updated." }.into());
                invite.set(false);
                people.restart();
            } }
        }
    }
}

#[component]
fn Person(
    person: Account,
    roles: Vec<Role>,
    may_remove: bool,
    mut request: Signal<Option<Change>>,
) -> Element {
    let session = use_context::<Session>();
    let mut selected = use_signal(String::new);
    let target = use_signal(String::new);
    let mut options = vec![Choice::new("", "Choose a role")];
    options.extend(
        roles
            .iter()
            .filter(|role| role.name != "integration.discord")
            .map(|r| Choice::new(&r.name, role_words(&r.name))),
    );
    let id = person.id;
    let label = person.display_name.clone();
    let ready = session.connected() && request.read().is_none();
    let mut managing = use_signal(|| false);
    let mut actions = vec![MenuItem::new(
        "manage",
        if managing() {
            "Close access settings"
        } else {
            "Manage access"
        },
    )];
    let mut removals = Vec::new();
    if may_remove {
        for item in &person.assignments {
            let location = scope_name(&item.scope, session);
            let name = role_words(&item.role);
            let name = name
                .split_once(" · ")
                .map_or(name.as_str(), |(name, _)| name);
            actions.push(
                MenuItem::new(
                    removals.len().to_string(),
                    format!("Remove {name} ({location})"),
                )
                .disabled(!ready),
            );
            removals.push(assign(&person, item, location, true));
        }
        if !owner(&person) {
            actions.push(MenuItem::new("disable", "Disable sign-in").disabled(!ready));
        }
    }
    let grant = roles
        .iter()
        .find(|role| role.name == selected())
        .and_then(|role| {
            let scope = boundary(&target())?;
            let location = scope_name(&scope, session);
            let item = Assignment {
                role: role.name.clone(),
                scope,
            };
            (!person.assignments.contains(&item)).then(|| assign(&person, &item, location, false))
        });
    rsx! {
        article { class:"settings-person ui-stack",
            div { class:"ui-row settings-heading",
                div {
                    strong { "{person.display_name}" }
                    if !person.display_name.eq_ignore_ascii_case(&person.handle) { span { class:"ui-caption", " · {person.handle}" } }
                }
                DropdownMenu { id:"access-{id}", label:"⋯",subject:person.display_name.clone(),items:actions,
                    on_select:move |action:String| {
                        if action=="manage" {
                            managing.toggle();
                        } else if ready && may_remove {
                            if action=="disable" {
                                request.set(Some(Change { op:"account.disable", action:"Disable sign-in".into(),
                                    summary:format!("{label} will lose access. Existing sessions and credentials will stop working."),
                                    input:json!({"account_id":id}), destructive:true }));
                            } else if let Some(change)=action.parse::<usize>().ok().and_then(|i|removals.get(i)) {
                                request.set(Some(change.clone()));
                            }
                        }
                    } }
            }
            if person.assignments.is_empty() { p { "No rights yet." } }
            for item in &person.assignments {
                p { {rights(item,&scope_name(&item.scope,session))} }
            }
            if managing() {
                if person.display_name.eq_ignore_ascii_case(&person.handle) { p { class:"ui-caption", "Sign-in name {person.handle}" } }
                if let Some(at) = person.last_login { p { "Last signed in " Ago { at:at.to_string() } } }
                if !roles.is_empty() {
                    Select { id:"role-{id}", label:"Role", required:true, value:selected(), options,
                        on_select:move |value|selected.set(value) }
                    Boundary { id:"role-where-{id}", value:target }
                    if let Some(role) = roles.iter().find(|r| r.name==selected()) {
                        Details { label:"Rights in this role", p { {role.capabilities.join(", ")} } }
                    }
                    if !selected.read().is_empty() {
                        if boundary(&target()).is_none() {
                            p { role:"status", "Choose where this role should apply." }
                        } else if grant.is_none() {
                            p { role:"status", "This person already has that role here." }
                        } else {
                            p { role:"status", "This role hasn’t been granted." }
                        }
                    }
                    Button { label:"Give role", disabled:!ready || grant.is_none(), on_press:move |_|request.set(grant.clone()) }
                }
                Button {label:"Done",on_press:move |_| managing.set(false)}
            }
        }
    }
}

fn invitation(handle: &str, name: &str, password: &str) -> Option<Value> {
    let handle = handle.trim();
    let name = name.trim();
    if handle.is_empty()
        || handle.len() > 64
        || !handle
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        || name.is_empty()
        || name.len() > 128
        || name.contains(char::is_control)
        || password.chars().count() < 12
        || password.len() > 1024
    {
        return None;
    }
    Some(json!({"handle":handle,"display_name":name,"password":password}))
}

#[component]
fn Invite(mut request: Signal<Option<Change>>, on_back: EventHandler<()>) -> Element {
    let mut name = use_signal(String::new);
    let mut handle = use_signal(String::new);
    let mut password = use_signal(String::new);
    let mut error = use_signal(|| false);
    let dirty = !name.read().is_empty() || !handle.read().is_empty() || !password.read().is_empty();
    rsx! {
        section { class:"ui-stack", h3 { "Invite somebody" }
            p { "Create a local sign-in, then give it a role. Share the password privately. Atoll doesn’t send an email." }
            TextField { id:"invite-name", label:"Display name", value:name(), required:true, on_edit:move |v|name.set(v) }
            TextField { id:"invite-handle", label:"Sign-in name", value:handle(), required:true, autocomplete:"off".to_owned(),
                hint:"Use up to 64 letters, numbers, dots, dashes or underscores.".to_owned(), on_edit:move |v|handle.set(v) }
            TextField { id:"invite-password", kind:TextKind::Password, label:"Password", value:password(), required:true,
                autocomplete:"new-password".to_owned(), hint:"Use at least 12 characters.".to_owned(), on_edit:move |v|password.set(v) }
            if error() { p { role:"alert", "Check both names and enter a password of at least 12 characters." } }
            if dirty { p { role:"status", "This sign-in hasn’t been created." } }
            div { class:"ui-row",
                Button { id:"invite-save", label:"Create sign-in", variant:ButtonVariant::Game, disabled:request.read().is_some(),
                    on_press:move |_| {
                        let Some(input) = invitation(&handle(),&name(),&password.read()) else {error.set(true);return;};
                        password.set(String::new());
                        error.set(false);
                        request.set(Some(Change { op:"account.create", action:"Create local sign-in".into(),
                            summary:format!("{} can sign in as {}. They will have no rights until you give them a role.",name().trim(),handle().trim()), input,destructive:false }));
                    } }
                Button { label:"Cancel", on_press:on_back }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn own_sign_in_and_the_last_installation_owner_have_no_removal_action() {
        let mut person = Account {
            id: AccountId::generate(),
            handle: "operator".into(),
            display_name: "Operator".into(),
            state: "active".into(),
            last_login: None,
            assignments: vec![Assignment {
                role: "owner".into(),
                scope: None,
            }],
        };
        assert!(owner(&person));
        assert_eq!(
            rights(&person.assignments[0], "All networks"),
            "May do everything, in all networks."
        );
        assert!(!may_remove(&person, Some("another"), 1, &[]));
        assert!(!may_remove(&person, Some("OPERATOR"), 2, &[]));
        assert!(may_remove(&person, Some("another"), 2, &[]));
        assert!(!may_remove(&person, None, 2, &[]));
        let roles = vec![Role {
            name: "owner".into(),
            capabilities: vec!["auth.admin".into()],
        }];
        assert!(!may_remove(&person, None, 2, &roles));
        person.assignments[0].scope = Some(Scope::Network(NetworkId::generate()));
        assert!(!owner(&person));
        assert!(may_remove(&person, None, 1, &roles));
        assert!(!may_remove(&person, Some("operator"), 1, &roles));
        person.state = "disabled".into();
        assert!(!may_remove(&person, Some("another"), 1, &roles));
    }

    #[test]
    fn special_duties_explain_the_power_being_granted() {
        for (role, wording) in [
            ("duty.evidence", "evidence"),
            ("duty.sanctions", "penalties"),
            ("duty.appeals", "appeals"),
            ("duty.privacy", "erases player data"),
        ] {
            let text = role_words(role);
            assert!(text.contains(wording) && !text.contains("duty."), "{text}");
        }
    }

    #[test]
    fn lost_scope_never_grants_installation_rights() {
        assert_eq!(boundary("all"), Some(None));
        assert_eq!(boundary(""), None);
        assert_eq!(boundary("broken"), None);
        let id = NetworkId::generate();
        assert_eq!(boundary(&id.to_string()), Some(Some(Scope::Network(id))));
    }
    #[test]
    fn removal_keeps_every_scope_including_non_network_grants() {
        let grant = Assignment {
            role: "builder".into(),
            scope: Some(Scope::Namespace("reef".into())),
        };
        let person = Account {
            id: AccountId::generate(),
            handle: "builder".into(),
            display_name: "Builder".into(),
            state: "active".into(),
            last_login: None,
            assignments: vec![grant.clone()],
        };
        let change = assign(&person, &grant, "Content in reef".into(), true);
        assert_eq!(change.input["scope"], json!(grant.scope));
        assert_eq!(change.input["remove"], true);
        assert_eq!(change.input["account_id"], json!(person.id));
    }
}
