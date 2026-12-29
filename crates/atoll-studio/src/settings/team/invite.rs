//! Invite somebody in one dialog: who, what they may do, and the text to hand
//! over. The host has no single operation for this, so two reviewed changes
//! run one after the other. Each plan is kept until its outcome is known: a
//! repeated apply of the same plan returns the first receipt, which is why a
//! second try cannot create a second account.
use super::super::private;
use super::{Account, directory, password as handed, roles, scope_name};
use crate::{
    instances::{failure, read},
    networks::Network,
    workspace::Session,
};
use atoll_client::Client;
use atoll_types::{AccountId, ApiError, ErrorCode, Plan, Scope, Timestamp};
use atoll_ui::{
    Button, ButtonVariant, Choice, ReadState, Select, TextField, TextKind,
    page::{self, Details, Steps},
};
use dioxus::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

const HANDLE: usize = 64;

/// Borrows the password, so that the dialog keeps no second copy. The client
/// still turns it into a JSON value for the request, which nobody can wipe.
#[derive(Serialize)]
struct NewAccount<'a> {
    handle: &'a str,
    display_name: &'a str,
    password: &'a str,
}

/// Everything that the third step reviews. Fixed when the review opens.
#[derive(Clone, PartialEq)]
struct Person {
    name: String,
    handle: String,
    role: String,
    scope: Option<Scope>,
}

impl Person {
    fn grant(&self, account: AccountId) -> Value {
        json!({"account_id":account,"role":self.role,"scope":self.scope,"remove":false})
    }
}

#[derive(Clone, PartialEq)]
enum Stage {
    /// Nothing is written yet.
    Asking,
    /// The host didn't answer. The sign-in may or may not exist.
    Unsure(String),
    /// The sign-in exists without its role.
    NoRights(String),
    /// An answer was lost and the host forgot the request. The name is in
    /// use, and nobody can tell whether this dialog made it.
    Unknown,
    Done,
}

/// Which field a message is about.
#[derive(Clone, Copy, PartialEq)]
enum Field {
    None,
    Name,
    Handle,
    Password,
    Where,
}

type Problem = (Field, String);

fn general(text: &str) -> Problem {
    (Field::None, text.into())
}

fn plain(c: char) -> &'static str {
    match c {
        'ä' | 'æ' => "ae",
        'ö' | 'œ' => "oe",
        'ü' => "ue",
        'ß' => "ss",
        'à' | 'á' | 'â' | 'ã' | 'å' | 'ą' => "a",
        'ç' | 'ć' | 'č' => "c",
        'è' | 'é' | 'ê' | 'ë' | 'ę' | 'ě' => "e",
        'ì' | 'í' | 'î' | 'ï' => "i",
        'ł' => "l",
        'ñ' | 'ń' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ø' => "o",
        'ř' => "r",
        'ś' | 'š' => "s",
        'ù' | 'ú' | 'û' | 'ů' => "u",
        'ý' | 'ÿ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        _ => "",
    }
}

fn free(handle: &str, taken: &[String]) -> bool {
    !taken.iter().any(|used| used.eq_ignore_ascii_case(handle))
}

/// A sign-in name from a person's name: lower case, allowed letters, unused.
fn suggest(name: &str, taken: &[String]) -> String {
    let mut base = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            base.push(c);
        } else if c.is_whitespace() || c == '.' {
            if !base.is_empty() && !base.ends_with('.') {
                base.push('.');
            }
        } else {
            base.push_str(plain(c));
        }
    }
    // Only ASCII is left. Keep room for a number.
    base.truncate(HANDLE - 6);
    let base = base.trim_matches(['.', '-', '_']);
    let base = match (base, name.trim()) {
        ("", "") => return String::new(),
        ("", _) => "member",
        (base, _) => base,
    };
    if free(base, taken) {
        return base.to_owned();
    }
    (2u32..)
        .map(|n| format!("{base}{n}"))
        .find(|candidate| free(candidate, taken))
        .unwrap_or_default()
}

fn check(
    name: &str,
    handle: &str,
    own: Option<&str>,
    taken: &[String],
) -> Result<(), (Field, &'static str)> {
    if name.is_empty() || name.len() > 128 || name.contains(char::is_control) {
        return Err((Field::Name, "Enter a name of up to 128 characters."));
    }
    if handle.is_empty()
        || handle.len() > HANDLE
        || !handle
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    {
        return Err((
            Field::Handle,
            "Use up to 64 letters, numbers, dots, dashes or underscores as sign-in name.",
        ));
    }
    if !free(handle, taken) {
        return Err((
            Field::Handle,
            "Somebody already uses this sign-in name. Choose another one.",
        ));
    }
    if own.is_some_and(|p| p.chars().count() < 12 || p.len() > 1024) {
        return Err((
            Field::Password,
            "Use at least 12 characters for the password, or leave it empty and Atoll makes one.",
        ));
    }
    Ok(())
}

/// The address of Studio for somebody whose roles apply here. Without a role
/// for all networks they can't see the list of them, and Studio would ask for
/// the ID of a network. So the address names one of theirs.
pub(super) fn address_for<'a>(scopes: impl Iterator<Item = &'a Option<Scope>> + Clone) -> String {
    let address = private::address();
    let network = scopes.clone().find_map(|scope| match scope {
        Some(Scope::Network(id)) => Some(*id),
        _ => None,
    });
    match network {
        Some(id) if scopes.clone().all(Option::is_some) => {
            format!("{address}{}", crate::Route::overview(Some(id)))
        }
        _ => address,
    }
}

fn invitation(address: &str, handle: &str, password: &str, until: &str) -> Zeroizing<String> {
    let mut text = Zeroizing::new(String::with_capacity(
        address.len() + handle.len() + password.len() + until.len() + 160,
    ));
    for part in [
        "Studio: ",
        address,
        "\nSign-in name: ",
        handle,
        "\nPassword: ",
        password,
        "\nYou choose your own password when you first sign in. This one works until ",
        until,
        ".",
    ] {
        text.push_str(part);
    }
    text
}

fn uncertain(error: &ApiError) -> bool {
    error.retryable && error.code != ErrorCode::Conflict
}

/// Reloading would lose the password, so never advise it here.
fn role_failure(error: &ApiError) -> String {
    if error.code == ErrorCode::Conflict {
        "Something changed at the same moment. Press “Try again”. Don’t reload this page.".into()
    } else {
        failure(error)
    }
}

#[component]
pub(super) fn Invite(
    client: Signal<Client>,
    people: Vec<Account>,
    /// `true` when the list of people may have changed.
    on_close: EventHandler<bool>,
) -> Element {
    let session = use_context::<Session>();
    let networks = directory(session);
    let several = networks.len() > 1;
    let none = matches!(&*session.networks.read(), ReadState::Empty);
    let mut step = use_signal(|| 1usize);
    let mut name = use_signal(String::new);
    let mut handle = use_signal(String::new);
    let mut edited = use_signal(|| false);
    let mut own = use_signal(|| Zeroizing::new(String::new()));
    let role = use_signal(String::new);
    let target = use_signal(|| first_target(session.network, &networks));
    let mut problem = use_signal(|| None::<Problem>);
    let mut busy = use_signal(|| None::<&'static str>);
    let mut stage = use_signal(|| Stage::Asking);
    // From the first lost answer on, only the host knows what exists.
    let mut doubt = use_signal(|| false);
    let mut person = use_signal(|| None::<Person>);
    // The password exists only while the third step is open.
    let mut password = use_signal(|| Zeroizing::new(String::new()));
    let mut create = use_signal(|| None::<Plan>);
    let mut account = use_signal(|| None::<AccountId>);
    let mut until = use_signal(handed::in_a_week);
    let grant = use_signal(|| None::<Plan>);
    let copied = use_signal(|| None::<bool>);
    let mut warned = use_signal(|| false);

    let taken = people.iter().map(|p| p.handle.clone()).collect::<Vec<_>>();
    // Any existing account answers the question whether the caller may give a
    // role: the host checks that before it looks at the account's own roles.
    let probe = people.first().map(|p| p.id);
    let chosen = if several {
        super::boundary(&target())
    } else if none {
        Some(None)
    } else {
        // A list that couldn't be read is not an installation without networks.
        networks.first().map(|n| Some(Scope::Network(n.id)))
    };
    let (roles, note) = roles::use_offers(client, &chosen, None, networks.len() == 1);
    let (first, more) = roles::cards(&roles, &chosen.clone().flatten(), several);
    let card = first
        .iter()
        .chain(&more)
        .find(|card| card.role == role())
        .cloned();

    let mut forget = move || {
        password.set(Zeroizing::new(String::new()));
        create.set(None);
    };
    let failed = move |error: &ApiError| {
        if error.code == ErrorCode::Unauthorized {
            session.expired.call(());
        }
    };

    // Ask the host about both changes before it writes anything.
    let review = use_callback(move |next: Person| {
        if busy.peek().is_some() {
            return;
        }
        let typed = own.peek().clone();
        let secret = if typed.is_empty() {
            private::password()
        } else {
            Some(typed)
        };
        let Some(secret) = secret else {
            problem.set(Some(general(
                "This browser couldn’t make a safe password. Go back and choose one under “More options”.",
            )));
            return;
        };
        problem.set(None);
        busy.set(Some("Checking"));
        spawn(async move {
            let client = client.peek().clone();
            let result = async {
                if let Some(probe) = probe {
                    match client.dry_run("role.assign", &next.grant(probe)).await {
                        Err(error) if error.code == ErrorCode::Forbidden => {
                            return Err((
                                2,
                                general("You can’t give this role, because you don’t have all of its rights yourself. Choose another one."),
                            ));
                        }
                        // The account may hold the role already. That is no
                        // obstacle for the person being invited.
                        Err(error) if error.code != ErrorCode::Conflict => {
                            failed(&error);
                            return Err((2, general(&failure(&error))));
                        }
                        _ => {}
                    }
                }
                client
                    .plan(
                        "account.create",
                        &NewAccount {
                            handle: &next.handle,
                            display_name: &next.name,
                            password: &secret,
                        },
                    )
                    .await
                    .map_err(|error| {
                        failed(&error);
                        match error.code {
                            ErrorCode::Conflict => (
                                1,
                                (
                                    Field::Handle,
                                    format!(
                                        "“{}” is taken. Choose another sign-in name.",
                                        next.handle
                                    ),
                                ),
                            ),
                            _ => (2, general(&failure(&error))),
                        }
                    })
            }
            .await;
            busy.set(None);
            match result {
                Ok(plan) => {
                    create.set(Some(plan));
                    password.set(secret);
                    person.set(Some(next));
                    stage.set(Stage::Asking);
                    step.set(3);
                }
                Err((back, message)) => {
                    step.set(back);
                    problem.set(Some(message));
                }
            }
        });
    });

    let apply = use_callback(move |()| {
        if busy.peek().is_some() || !session.connected() {
            return;
        }
        let (Some(next), Some(plan)) = (person.peek().clone(), create.peek().clone()) else {
            return;
        };
        let secret = password.peek().clone();
        problem.set(None);
        busy.set(Some("Creating"));
        spawn(async move {
            let client = client.peek().clone();
            let existing = *account.peek();
            let id = match existing {
                Some(id) => id,
                None => {
                    let created = client
                        .clone()
                        .confirm(&plan.digest)
                        .apply::<AccountId>(
                            "account.create",
                            &NewAccount {
                                handle: &next.handle,
                                display_name: &next.name,
                                password: &secret,
                            },
                            plan.plan_id,
                            None,
                        )
                        .await;
                    match created {
                        Ok(receipt) => {
                            account.set(Some(receipt.output));
                            until.set(handed::works_until(&client, receipt.output).await);
                            receipt.output
                        }
                        Err(error) => {
                            failed(&error);
                            if uncertain(&error) {
                                doubt.set(true);
                                busy.set(None);
                                stage.set(Stage::Unsure(failure(&error)));
                                return;
                            }
                            // This plan is spent. The host would have returned
                            // its receipt, unless it restarted after a lost
                            // answer. Look before saying that nothing exists.
                            let exists = doubt()
                                && read::<Vec<Account>>(&client, "account.list", &json!({}))
                                    .await
                                    .map_or(true, |people| {
                                        people
                                            .iter()
                                            .any(|p| p.handle.eq_ignore_ascii_case(&next.handle))
                                    });
                            busy.set(None);
                            forget();
                            if exists {
                                stage.set(Stage::Unknown);
                                return;
                            }
                            // Plan again, which also names a taken sign-in name.
                            doubt.set(false);
                            stage.set(Stage::Asking);
                            step.set(2);
                            problem.set(Some(if error.code == ErrorCode::Conflict {
                                general("Nothing was created, because something changed or the review waited too long. Press “Next” to check it again.")
                            } else {
                                general(&failure(&error))
                            }));
                            return;
                        }
                    }
                }
            };
            let given = give(&client, &next, id, grant).await;
            busy.set(None);
            match given {
                Ok(()) => stage.set(Stage::Done),
                Err(error) => {
                    failed(&error);
                    stage.set(Stage::NoRights(role_failure(&error)));
                }
            }
        });
    });

    let written = account().is_some();
    let done = stage() == Stage::Done;
    let unknown = stage() == Stage::Unknown;
    let unsure = matches!(stage(), Stage::Unsure(_));
    // A reload or a closed tab would lose the password as well.
    crate::kraken::use_edits(
        (written || unsure || busy() == Some("Creating")) && copied() != Some(true),
        false,
    );
    let close = move |()| {
        // No way out may lose the password without a word.
        let at_stake = account.peek().is_some() || matches!(&*stage.peek(), Stage::Unsure(_));
        if at_stake && *copied.peek() != Some(true) && !*warned.peek() {
            warned.set(true);
            return;
        }
        let changed = at_stake || *stage.peek() == Stage::Unknown;
        password.set(Zeroizing::new(String::new()));
        own.set(Zeroizing::new(String::new()));
        on_close.call(changed);
    };
    let mut finish = close;
    let offered = card.is_some();
    let advance = move |_| {
        problem.set(None);
        match step() {
            1 => {
                let password = own.peek();
                let password = (!password.is_empty()).then_some(password.as_str());
                match check(name.peek().trim(), handle.peek().trim(), password, &taken) {
                    Ok(()) => step.set(2),
                    Err((field, message)) => problem.set(Some((field, message.into()))),
                }
            }
            2 => {
                let Some(chosen) = chosen.clone() else {
                    problem.set(Some(if several {
                        (Field::Where, "Choose where the role applies.".into())
                    } else {
                        general("Couldn’t load the networks. Close this and try again.")
                    }));
                    return;
                };
                if !offered {
                    problem.set(Some(general("Choose what this person may do.")));
                    return;
                }
                let scope = roles::place(&role.peek(), &chosen, several);
                review.call(Person {
                    name: name.peek().trim().to_owned(),
                    handle: handle.peek().trim().to_ascii_lowercase(),
                    role: role.peek().clone(),
                    scope,
                });
            }
            _ if done || unknown => finish(()),
            _ => apply.call(()),
        }
    };
    let at = |field: Field| problem().filter(|(f, _)| *f == field).map(|(_, text)| text);
    let leaving = (warned() && copied() != Some(true)).then(|| {
        if written {
            "You haven’t copied the invitation. The password is gone once this closes. Do it again to leave without it."
        } else {
            "The sign-in may exist already, and its password is gone once this closes. “Try again” finds out. Do it again to leave."
        }
        .to_owned()
    });
    let offline = step() > 1 && !done && !session.connected();
    let address = private::address();
    let used = people.iter().map(|p| p.handle.clone()).collect::<Vec<_>>();
    rsx! {
        Steps { title:"Invite somebody", step:step(), of:3,
            next:match (step(), stage()) {
                (1 | 2, _) => "Next",
                (_, Stage::Asking) => "Create the invitation",
                (_, Stage::Done) => "Done",
                (_, Stage::Unknown) => "Close",
                _ => "Try again",
            },
            pending:busy().map(str::to_owned),
            disabled:offline && !unknown,
            // The field may stand in a closed “More options”.
            problem:at(Field::None).or_else(||at(Field::Password)).or(leaving)
                .or(offline.then(||"Not connected to Atoll. You can go on when the connection is back.".to_owned())),
            // Once the sign-in exists, or may exist, only finishing is left.
            can_go_back:!written && !unsure && !unknown,
            can_cancel:!done && !unknown,
            on_cancel:close,
            on_back:move |_| {
                problem.set(None);
                forget();
                step.set(step().saturating_sub(1).max(1));
            },
            on_next:advance,
            if step()==1 {
                h3 { "Who?" }
                TextField { id:"invite-name", label:"Name", value:name(), error:at(Field::Name), required:true, autocomplete:"off",
                    on_edit:move |v:String| {
                        if !edited() { handle.set(suggest(&v, &used)); }
                        name.set(v);
                        problem.set(None);
                    } }
                TextField { id:"invite-handle", label:"Sign-in name", value:handle(), error:at(Field::Handle), required:true, autocomplete:"off",
                    on_edit:move |v:String| { edited.set(!v.is_empty()); handle.set(v); problem.set(None); } }
                if private::only_here(&address) {
                    p { "Studio opens only on the computer that runs Atoll, at {address}. Somebody else needs an SSH tunnel to it or a host with TLS. The guide names both under “Troubleshooting”." }
                }
                Details { label:"More options", open:at(Field::Password).is_some() || !own.read().is_empty(),
                    TextField { id:"invite-password", kind:TextKind::Password, label:"Password", error:at(Field::Password), value:own.read().to_string(),
                        autocomplete:"new-password", hint:"Leave this empty and Atoll makes a safe one. Your own needs at least 12 characters.",
                        on_edit:move |v|{ own.set(Zeroizing::new(v)); problem.set(None); } }
                }
            } else if step()==2 {
                h3 { "What may they do?" }
                if several {
                    Where { networks:networks.clone(), value:target, problem, error:at(Field::Where) }
                }
                if let Some(message) = note {
                    p { role:"status", "{message}" }
                }
                Cards { cards:first, role, problem }
                if !more.is_empty() {
                    Details { label:"More roles", open:more.iter().any(|card|card.role==role()),
                        Cards { cards:more, role, problem }
                    }
                }
                if let Some(rights) = roles.iter().find(|r|r.name==role()) {
                    Details { label:"Every right in this role", p { {rights.capabilities.join(", ")} } }
                }
            } else if let Some(person) = person() { div { class:"ui-stack",
                if unknown {
                    h3 { "What happened?" }
                    p { role:"alert", "Atoll can’t tell whether “{person.handle}” comes from this invitation. Close this and look in the team. If the sign-in is there, give {person.name} a new password and choose a role." }
                } else if !written {
                    h3 { "What will happen" }
                    p { "{person.name} can sign in as {person.handle}." }
                    if let Some(card) = &card {
                        p { "{person.name} gets the role “{card.title}” in {place_name(&person.scope, session)}. {card.detail}" }
                    }
                    if own.read().is_empty() {
                        p { "Atoll makes the password and shows it to you once." }
                    } else {
                        p { "They sign in with the password you chose, and then choose their own." }
                    }
                    if let Some(plan) = create() {
                        Details { label:"Technical details",
                            pre { {serde_json::to_string_pretty(&json!({
                                "account.create":plan.impact.changes,
                                "role.assign":{"role":person.role,"scope":person.scope},
                                "digest":plan.digest,
                            })).unwrap_or_default()} }
                        }
                    }
                    if let Stage::Unsure(message) = stage() {
                        p { role:"alert", "{message} The sign-in may exist already. Trying again won’t create a second one." }
                    }
                } else {
                    h3 { "Give them this" }
                    match stage() {
                        Stage::NoRights(message) => rsx! {
                            p { role:"alert", "{person.name} can sign in, but has no rights yet. {message}" }
                        },
                        Stage::Done => rsx! { p { role:"status", "{person.name} is on the team." } },
                        _ => rsx! {},
                    }
                    Handover { address:address_for(std::iter::once(&person.scope)), handle:person.handle.clone(), password, copied, until }
                }
            } }
        }
    }
}

/// Give the role under its own plan. Keep that plan while the outcome is open.
/// A kept plan can grow too old or stale: then ask once more at once.
async fn give(
    client: &Client,
    person: &Person,
    id: AccountId,
    kept: Signal<Option<Plan>>,
) -> Result<(), ApiError> {
    let again = kept.peek().is_some();
    match attempt(client, person, id, kept).await {
        Err(error) if again && error.code == ErrorCode::Conflict => {
            attempt(client, person, id, kept).await
        }
        result => result,
    }
}

async fn attempt(
    client: &Client,
    person: &Person,
    id: AccountId,
    mut kept: Signal<Option<Plan>>,
) -> Result<(), ApiError> {
    let input = person.grant(id);
    let earlier = kept.peek().clone();
    let result = async {
        let plan = match earlier {
            Some(plan) => plan,
            None => {
                let plan = client.plan("role.assign", &input).await?;
                kept.set(Some(plan.clone()));
                plan
            }
        };
        client
            .clone()
            .confirm(&plan.digest)
            .apply::<Value>("role.assign", &input, plan.plan_id, None)
            .await
    }
    .await;
    let Err(error) = result else {
        return Ok(());
    };
    if uncertain(&error) {
        return Err(error);
    }
    // This plan is spent. The next try makes a new one, unless somebody gave
    // the role in the meantime.
    kept.set(None);
    if error.code == ErrorCode::Conflict {
        let people = read::<Vec<Account>>(client, "account.list", &json!({})).await?;
        if people.iter().any(|p| {
            p.id == id
                && p.assignments
                    .iter()
                    .any(|a| a.role == person.role && a.scope == person.scope)
        }) {
            return Ok(());
        }
    }
    Err(error)
}

fn first_target(current: Option<atoll_types::NetworkId>, networks: &[Network]) -> String {
    current
        .filter(|id| networks.iter().any(|n| n.id == *id))
        .map(|id| id.to_string())
        .unwrap_or_default()
}

fn place_name(scope: &Option<Scope>, session: Session) -> String {
    match scope {
        None => "all networks".into(),
        scope => scope_name(scope, session),
    }
}

#[component]
fn Where(
    networks: Vec<Network>,
    mut value: Signal<String>,
    mut problem: Signal<Option<Problem>>,
    error: Option<String>,
) -> Element {
    let mut options = vec![Choice::new("", "Choose where")];
    options.extend(
        networks
            .iter()
            .map(|n| Choice::new(n.id.to_string(), n.name.clone())),
    );
    options.push(Choice::new("all", "All networks"));
    rsx! {
        Select { id:"invite-where", label:"Where", value:value(), options, required:true, error,
            on_select:move |v| { value.set(v); problem.set(None); } }
    }
}

#[component]
fn Cards(
    cards: Vec<roles::Card>,
    mut role: Signal<String>,
    mut problem: Signal<Option<Problem>>,
) -> Element {
    rsx! {
        div { class:"invite-roles",
            for card in cards {
                page::Choice { key:"{card.role}", title:card.title.clone(), detail:card.detail.clone(),
                    selected:role()==card.role,
                    on_select:{
                        let name = card.role.clone();
                        move |_| { role.set(name.clone()); problem.set(None); }
                    } }
            }
        }
    }
}

/// The only place that shows the password.
#[component]
pub(super) fn Handover(
    /// From `address_for`.
    address: String,
    handle: String,
    password: Signal<Zeroizing<String>>,
    mut copied: Signal<Option<bool>>,
    until: Signal<Timestamp>,
) -> Element {
    let text = invitation(&address, &handle, &password.read(), &handed::day(until()));
    let only_here = private::only_here(&address);
    rsx! {
        // Page translation may send the text to a service.
        pre { id:"invitation", class:"settings-credential", "translate":"no", {text.as_str()} }
        Button { id:"invite-copy", label:"Copy the invitation",
            variant:if copied()==Some(true) {ButtonVariant::Secondary} else {ButtonVariant::Game},
            on_press:move |_| {
                let text = invitation(&address, &handle, &password.peek(), &handed::day(*until.peek()));
                spawn(async move { copied.set(Some(private::copy(text).await)); });
            } }
        p { role:"status",
            if copied()==Some(true) { "Copied. " }
            else if copied()==Some(false) { "This browser didn’t allow copying. Select the text and copy it yourself. " }
            "The password is shown only now, so send it privately."
        }
        if only_here { p { "This address works only on the computer that runs Atoll, or through a tunnel to it." } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_suggested_sign_in_name_is_allowed_and_free() {
        let taken = ["lena".to_owned(), "Lena2".into(), "member".into()];
        for (name, expected) in [
            ("", ""),
            ("  ", ""),
            ("Mika", "mika"),
            ("Lena", "lena3"),
            ("Jörg  Müller", "joerg.mueller"),
            ("Zoë O'Neil ", "zoe.oneil"),
            ("Łukasz", "lukasz"),
            ("Мария", "member2"),
            ("...", "member2"),
        ] {
            assert_eq!(suggest(name, &taken), expected, "{name}");
        }
        let long = suggest(&"x".repeat(200), &["x".repeat(58)]);
        assert_eq!(long.len(), 59);
        assert!(check("Somebody", &long, None, &taken).is_ok());
    }

    #[test]
    fn the_first_step_says_what_is_wrong() {
        let taken = ["lena".to_owned()];
        assert!(check("Lena", "lena.b", None, &taken).is_ok());
        for (name, handle, own, field, word) in [
            ("", "mika", None, Field::Name, "name"),
            ("Lena", "LENA", None, Field::Handle, "already uses"),
            ("Lena", "le na", None, Field::Handle, "letters"),
            ("Lena", "mika", Some("too short"), Field::Password, "12"),
        ] {
            let (found, text) = check(name, handle, own, &taken).unwrap_err();
            assert!(found == field && text.contains(word), "{text}");
        }
        assert!(check("Lena", "mika", Some("long enough for it"), &taken).is_ok());
    }

    #[test]
    fn the_address_names_the_network_of_somebody_who_cannot_choose_one() {
        let network = atoll_types::NetworkId::generate();
        let (here, everywhere) = (Some(Scope::Network(network)), None);
        let content = Some(Scope::Namespace("base".into()));
        let address = |scopes: &[&Option<Scope>]| address_for(scopes.iter().copied());
        let plain = private::address();
        let place = format!("{plain}/overview?network={network}");
        assert_eq!(address(&[&here]), place);
        assert_eq!(address(&[&content, &here]), address(&[&here]));
        assert_eq!(address(&[&here, &everywhere]), plain);
        assert_eq!(address(&[]), plain);
        assert!(private::only_here(&address(&[&here])));
    }

    #[test]
    fn nobody_gets_every_network_by_accident() {
        let (a, b) = (
            atoll_types::NetworkId::generate(),
            atoll_types::NetworkId::generate(),
        );
        let networks = [Network {
            id: a,
            name: "Lagoon".into(),
        }];
        assert_eq!(first_target(Some(a), &networks), a.to_string());
        assert_eq!(first_target(Some(b), &networks), "");
        assert_eq!(first_target(None, &networks), "");
        assert_eq!(super::super::boundary(""), None);
    }
}
