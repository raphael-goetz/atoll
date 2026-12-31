//! Who may join: the people behind the setting in [`atoll_ops::access`].
//!
//! The login transaction decides, so two proxies cannot disagree and a name
//! is bound to one account only. An invitation is a name until its person
//! joins for the first time. From then on it belongs to the verified account,
//! whatever that is called later.
//!
//! A person who may not come in leaves nothing behind: no profile, no visit
//! and no row in the audit log. Anybody on the internet can knock.

use std::collections::BTreeSet;

use atoll_ops::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, ReadCheck, ReadOperation,
    RegistrationError, Registry, Risk,
    access::{self as setting, Door},
    audit::resource_target,
    control::JavaListener,
};
use atoll_store::{ReadTransaction, Storage, WriteTransaction, WriteTx};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, OperationId, PlayerId, Timestamp,
    access::{
        Access, AccessView, AddGuests, GUEST_BATCH, GUEST_LIMIT, Guest, Guests, RemoveGuest,
        SetAccess, is_player_name,
    },
    players::{PlayerRef, SessionEpoch},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    GUESTS, INVITED, LIVE, NAMES, PROFILES, SENT_HOME, STAFF_LINKS, Subject, links, list,
    privacy::PrivacySource, visits,
};
use crate::{AccountState, Authenticator, Scope, conflict, forbidden, privacy::history_cutoff};

const MANAGE: &str = "network.write";
const VISITS: &str = "players.read";

/// An invitation, under the lower-case name or under the account it is bound to.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Invitation {
    // Marks the invitation in the audit log, where a name has no place.
    id: OperationId,
    name: String,
    invited_at: Timestamp,
}

/// Why a verified account may not come in.
pub struct Refusal {
    /// The reference of an account that was here before, to look for a ban.
    /// After an erasure only a restriction that still applies has one.
    pub known: Option<PlayerRef>,
    /// The door that refused.
    pub door: Door,
}

/// How a login reaches the network.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    /// Somebody comes in, also after a lost connection.
    New,
    /// One visit goes on through another proxy. The authority has checked the
    /// single-use proof for that.
    Continued,
}

fn closed() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "This network does not let you in")
}

/// Accounts of everybody with a role in this network. A Minecraft account is
/// the same person in every network of an installation, and staff link it once.
fn team(tx: &impl ReadTransaction, network: NetworkId) -> Result<BTreeSet<PlayerId>, ApiError> {
    let mut linked = Vec::new();
    tx.visit(STAFF_LINKS, |account, row| {
        linked.push((account, row.value));
        Ok(())
    })?;
    let mut team = BTreeSet::new();
    for (account, (subject, generation)) in linked {
        let current = links::accounts(tx, subject)?
            .iter()
            .any(|link| link.generation == generation);
        if current && has_role(tx, network, account)? {
            team.insert(subject.player);
        }
    }
    Ok(team)
}

fn has_role(
    tx: &impl ReadTransaction,
    network: NetworkId,
    account: AccountId,
) -> Result<bool, ApiError> {
    let staff = match crate::accounts::account(tx, account) {
        Ok(row) => row.value,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let scope = Scope::Network(network);
    Ok(staff.state == AccountState::Active
        && !crate::roles::grants(tx, &staff.assignments, Some(&scope))?.is_empty())
}

fn guest(tx: &impl ReadTransaction, subject: Subject) -> Result<bool, ApiError> {
    Ok(tx
        .get(GUESTS, &(subject.network, subject.player))?
        .is_some())
}

fn may_join(
    tx: &impl ReadTransaction,
    subject: Subject,
    name: &str,
    access: Access,
) -> Result<bool, ApiError> {
    let pending = (subject.network, name.to_ascii_lowercase());
    Ok(
        access == Access::Invited && tx.get(INVITED, &pending)?.is_some()
            || welcome(tx, subject, access)?,
    )
}

/// The same for somebody whose invitation would have a bound account by now.
fn welcome(tx: &impl ReadTransaction, subject: Subject, access: Access) -> Result<bool, ApiError> {
    Ok(access == Access::Everyone
        || access == Access::Invited && guest(tx, subject)?
        || team(tx, subject.network)?.contains(&subject.player))
}

/// Whether this visit has to end because the owner sent the person home. An
/// opening, or an invitation since then, lets them stay. The mark ends with
/// the connection, so for a moment it says nothing about somebody who changes
/// proxies.
fn must_leave(
    tx: &impl ReadTransaction,
    subject: Subject,
    now: Timestamp,
) -> Result<bool, ApiError> {
    let key = (subject.network, subject.player);
    let setting = setting::load(tx, subject.network)?;
    Ok(
        (setting.just_cleared(now) || tx.get(SENT_HOME, &key)?.is_some())
            && !welcome(tx, subject, setting.at(now).access)?,
    )
}

/// Decide in the transaction that opens the session, before it stores
/// anything about the account. Binds the invitation of whoever comes in.
pub(super) fn admit(
    tx: &mut WriteTx,
    subject: Subject,
    name: &str,
    arrival: Arrival,
    now: Timestamp,
) -> Result<(), ApiError> {
    let key = (subject.network, subject.player);
    let allowed = match arrival {
        Arrival::Continued => !must_leave(tx, subject, now)?,
        Arrival::New => {
            let access = setting::load(tx, subject.network)?.at(now).access;
            may_join(tx, subject, name, access)?
        }
    };
    if !allowed {
        return Err(closed());
    }
    tx.delete(SENT_HOME, &key, None)?;
    let pending = (subject.network, name.to_ascii_lowercase());
    if let Some(row) = tx.get(INVITED, &pending)? {
        tx.delete(INVITED, &pending, Some(row.version))?;
        if !guest(tx, subject)? {
            tx.put(GUESTS, &key, &row.value, Some(0))?;
        }
    }
    Ok(())
}

/// The visit is over, so nothing is left to end.
pub(super) fn left(tx: &mut WriteTx, subject: Subject) -> Result<(), ApiError> {
    tx.delete(SENT_HOME, &(subject.network, subject.player), None)?;
    Ok(())
}

impl Authenticator {
    /// Whether the door refuses this verified account now. The login itself
    /// decides again. Ask before a login changes anything else.
    pub fn door_refusal(&self, subject: Subject, name: &str) -> Result<Option<Refusal>, ApiError> {
        Ok(self.store.read(|tx| {
            let now = Timestamp::now();
            let setting = setting::load(tx, subject.network)?;
            let door = setting.at(now);
            if may_join(tx, subject, name, door.access)? {
                return Ok(None);
            }
            refusal(tx, subject, door, now)
        })?)
    }

    /// The same for a visit that goes on through another proxy. It ends only
    /// for somebody who was sent home.
    pub fn sent_home(&self, subject: Subject) -> Result<Option<Refusal>, ApiError> {
        Ok(self.store.read(|tx| {
            let now = Timestamp::now();
            if !must_leave(tx, subject, now)? {
                return Ok(None);
            }
            let setting = setting::load(tx, subject.network)?;
            refusal(tx, subject, setting.at(now), now)
        })?)
    }

    /// The door of a network, and the sessions that were sent home and have
    /// not ended yet. A new connection has another epoch, so a late answer
    /// never ends the visit of somebody who was invited since.
    pub fn door(&self, network: NetworkId) -> Result<(Door, BTreeSet<SessionEpoch>), ApiError> {
        Ok(self.store.read(|tx| {
            let now = Timestamp::now();
            let door = setting::load(tx, network)?.at(now).clone();
            let mut home = BTreeSet::new();
            for player in sent_home(tx, network)? {
                let subject = Subject { network, player };
                if must_leave(tx, subject, now)?
                    && let Some(row) = tx.get(LIVE, &subject)?
                {
                    home.insert(row.value.session.epoch);
                    home.extend(row.value.transferred_from);
                }
            }
            Ok((door, home))
        })?)
    }
}

fn sent_home(tx: &impl ReadTransaction, network: NetworkId) -> Result<Vec<PlayerId>, ApiError> {
    let mut players = Vec::new();
    tx.visit_group(SENT_HOME, &network, |player, _| {
        players.push(player);
        Ok(())
    })?;
    Ok(players)
}

fn refusal(
    tx: &impl ReadTransaction,
    subject: Subject,
    door: &Door,
    now: Timestamp,
) -> atoll_store::Result<Option<Refusal>> {
    let known = match tx.get(PROFILES, &subject)? {
        Some(row) => Some(row.value.reference),
        None => {
            atoll_moderation::privacy::held_reference(tx, subject.network, subject.player, now)?
        }
    };
    Ok(Some(Refusal {
        known,
        door: door.clone(),
    }))
}

fn network(ctx: &Context) -> Result<NetworkId, ApiError> {
    if matches!(
        ctx.principal.kind(),
        PrincipalKind::Anonymous | PrincipalKind::Node | PrincipalKind::Server
    ) {
        return Err(forbidden());
    }
    ctx.principal
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| {
            ApiError::new(ErrorCode::Forbidden, "Choose a network to see who can join")
                .with_guidance("Select a network. network.directory shows them.")
        })
}

fn count(tx: &impl ReadTransaction, network: NetworkId) -> Result<usize, ApiError> {
    let mut guests = 0;
    tx.visit_group(INVITED, &network, |_, _| {
        guests += 1;
        Ok(())
    })?;
    tx.visit_group(GUESTS, &network, |_, _| {
        guests += 1;
        Ok(())
    })?;
    Ok(guests)
}

fn view(
    ctx: &Context,
    tx: &impl ReadTransaction,
    network: NetworkId,
    now: Timestamp,
) -> Result<AccessView, ApiError> {
    let setting = setting::load(tx, network)?;
    let door = setting.at(now);
    Ok(AccessView {
        access: door.access,
        reopens_at: door.reopens_at,
        reopens_for: door.reopens_at.map(|_| setting.reopens_for()),
        message: door.message.clone(),
        guests: u32::try_from(count(tx, network)?).unwrap_or(u32::MAX),
        accounts_checked: ctx
            .service::<JavaListener>()
            .ok()
            .filter(|proxy| proxy.network == network)
            .map(|proxy| proxy.accounts_checked),
    })
}

async fn read<T: Send + 'static>(
    ctx: &Context,
    query: impl FnOnce(&Context, &atoll_store::Snapshot, NetworkId) -> Result<T, ApiError>
    + Send
    + 'static,
) -> Result<T, ApiError> {
    let network = network(ctx)?;
    let store = ctx.service::<crate::Service>()?.0.store.clone();
    let ctx = ctx.clone();
    tokio::task::spawn_blocking(move || {
        store
            .read(|tx| Ok(query(&ctx, tx, network)?))
            .map_err(ApiError::from)
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Player worker stopped"))?
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

struct Get;

impl Operation for Get {
    type Input = Empty;
    type Output = AccessView;
    const NAME: &'static str = "network.access.get";
    const SUMMARY: &'static str = "Show who may join this network";
    const DESCRIPTION: &'static str = "Shows whether everyone, only invited people or only the team may join, when a closed network opens again, your own sentence for refused people and the number of invited people. If accounts_checked is false, the proxy does not check accounts, and names prove nothing.";
    const CAPABILITY: &'static str = "network.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<AccessView, ApiError> {
        read(ctx, |ctx, tx, network| {
            view(ctx, tx, network, Timestamp::now())
        })
        .await
    }
}

struct Set;

impl Operation for Set {
    type Input = SetAccess;
    type Output = AccessView;
    const NAME: &'static str = "network.access.set";
    const SUMMARY: &'static str = "Choose who may join this network";
    const DESCRIPTION: &'static str = "everyone lets in everybody who is not banned. invited lets in the people of network.guest.list and the team. team lets in only people whose Minecraft account is linked to a Studio account with a role in this network, until reopens_at if you set it. The plan says how many people who are online now could not join again and whether you could. They stay until they leave, unless send_home is true. People who are hidden from the player list are not counted. A ban is stronger than every setting.";
    const CAPABILITY: &'static str = MANAGE;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

/// Everybody who is online and could not come back through `access`.
fn outsiders(
    tx: &impl ReadTransaction,
    network: NetworkId,
    access: Access,
) -> Result<Vec<PlayerId>, ApiError> {
    if access == Access::Everyone {
        return Ok(Vec::new());
    }
    let team = team(tx, network)?;
    let mut found = Vec::new();
    tx.visit(LIVE, |subject, _| {
        if subject.network == network && !team.contains(&subject.player) {
            found.push(subject.player);
        }
        Ok(())
    })?;
    if access == Access::Invited {
        tx.visit_group(GUESTS, &network, |player, _| {
            found.retain(|other| *other != player);
            Ok(())
        })?;
    }
    Ok(found)
}

/// Whether the member of staff behind this request could join. `None` for a
/// caller that is no person of this installation.
fn caller_joins(
    ctx: &Context,
    tx: &impl ReadTransaction,
    network: NetworkId,
    access: Access,
) -> Result<Option<bool>, ApiError> {
    let Ok(account) = ctx.principal.id.parse::<AccountId>() else {
        return Ok(None);
    };
    if tx.get(crate::accounts::ACCOUNTS, &account)?.is_none() {
        return Ok(None);
    }
    if access == Access::Everyone {
        return Ok(Some(true));
    }
    let linked = tx.get(STAFF_LINKS, &account)?.map(|row| row.value.0.player);
    Ok(Some(match linked {
        Some(player) => {
            team(tx, network)?.contains(&player)
                || access == Access::Invited && guest(tx, Subject { network, player })?
        }
        None => false,
    }))
}

impl Mutation for Set {
    // Who may join is a permission: ADR-0011 leaves it to a person.
    const HUMAN_CONFIRMATION: bool = true;
    // People come and go between the plan and the change.
    const REPORTED: &'static [&'static str] = &["online_refused"];

    fn preview(
        &self,
        ctx: &Context,
        input: &SetAccess,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let network = network(ctx)?;
        let now = Timestamp::now();
        let before = setting::load(tx, network)?;
        let after = before.change(input, now)?;
        let mut online = 0_u64;
        for player in outsiders(tx, network, input.access)? {
            // The count of the player list leaves them out as well.
            if let Some(row) = tx.get(PROFILES, &Subject { network, player })?
                && row.value.visible(tx, network)?
            {
                online += 1;
            }
        }
        let you = caller_joins(ctx, tx, network, input.access)?;
        let mut warnings = Vec::new();
        if you == Some(false) {
            warnings.push(match input.access {
                Access::Team => "You could not join: your Studio account has no linked Minecraft account.",
                _ => "Unless you invited your own name, you could not join: your Studio account has no linked Minecraft account.",
            }.to_owned());
        }
        Ok(Preview {
            observed: json!(before),
            impact: Impact {
                resources: vec![network.to_string()],
                changes: json!({
                    "access": input.access,
                    "before": before.at(now).access,
                    "reopens_at": input.reopens_at,
                    "reopens_for": input.reopens_at.map(|_| after.reopens_for()),
                    "online_refused": online,
                    "send_home": input.send_home,
                    "you_can_join": you,
                }),
                warnings,
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: SetAccess,
        tx: &mut WriteTx,
    ) -> Result<AccessView, ApiError> {
        let network = network(ctx)?;
        let now = Timestamp::now();
        let next = setting::load(tx, network)?.change(&input, now)?;
        setting::store(tx, network, &next)?;
        // An earlier change may still be sending people home whom this one
        // lets stay.
        for player in sent_home(tx, network)? {
            tx.delete(SENT_HOME, &(network, player), None)?;
        }
        if input.send_home {
            for player in outsiders(tx, network, input.access)? {
                tx.put(SENT_HOME, &(network, player), &(), None)?;
            }
        }
        view(ctx, tx, network, now)
    }
}

/// Where an invitation is stored.
#[derive(Clone, PartialEq)]
enum Place {
    Name(String),
    Account(PlayerId),
}

/// Every invitation as this reader sees it. Whoever is hidden from the player
/// list, or has no visit left there, looks like somebody who never joined.
fn invitations(
    tx: &impl ReadTransaction,
    network: NetworkId,
    visits_shown: bool,
    now: Timestamp,
) -> Result<Vec<(Place, OperationId, Guest)>, ApiError> {
    let cutoff = history_cutoff(tx, now)?;
    let mut found = Vec::new();
    let row = |invitation: Invitation| Guest {
        name: invitation.name,
        invited_at: invitation.invited_at,
        joined_at: None,
        online: false,
    };
    tx.visit_group(INVITED, &network, |name, record| {
        let id = record.value.id;
        found.push((Place::Name(name), id, row(record.value)));
        Ok(())
    })?;
    let mut bound = Vec::new();
    tx.visit_group(GUESTS, &network, |player, record| {
        bound.push((player, record.value));
        Ok(())
    })?;
    for (player, invitation) in bound {
        let id = invitation.id;
        let mut guest = row(invitation);
        if visits_shown
            && let Some((profile, history)) = list::known(tx, Subject { network, player }, cutoff)?
        {
            guest.name = profile.profile.name;
            guest.joined_at = visits::last_start(&history);
            guest.online = history.last().is_some_and(|visit| visit.ended_at.is_none());
        }
        found.push((Place::Account(player), id, guest));
    }
    found.sort_by_cached_key(|(_, _, guest)| guest.name.to_ascii_lowercase());
    Ok(found)
}

struct List;

impl Operation for List {
    type Input = Empty;
    type Output = Guests;
    const NAME: &'static str = "network.guest.list";
    const SUMMARY: &'static str = "List the people who are invited to this network";
    const DESCRIPTION: &'static str = "Lists every invitation by name. With players.read it also says when each person last joined, as player.list does. A person whom player.list does not show looks as if they never joined.";
    const CAPABILITY: &'static str = MANAGE;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<Guests, ApiError> {
        read(ctx, |ctx, tx, network| {
            let visits_shown = ctx.principal.allows(VISITS);
            Ok(Guests {
                guests: invitations(tx, network, visits_shown, Timestamp::now())?
                    .into_iter()
                    .map(|(_, _, guest)| guest)
                    .collect(),
                visits_shown,
            })
        })
        .await
    }

    fn read_grants(output: &Guests) -> &'static [&'static str] {
        if output.visits_shown { &[VISITS] } else { &[] }
    }

    // Somebody who was hidden or erased a moment ago must not slip through.
    fn read_check(output: &Guests) -> Option<ReadCheck> {
        let shown: Vec<_> = output
            .guests
            .iter()
            .filter(|guest| guest.joined_at.is_some())
            .map(|guest| guest.name.clone())
            .collect();
        (!shown.is_empty()).then(|| {
            let check: ReadCheck = std::sync::Arc::new(move |ctx, tx| {
                let current: BTreeSet<_> = invitations(tx, network(ctx)?, true, Timestamp::now())?
                    .into_iter()
                    .filter(|(_, _, guest)| guest.joined_at.is_some())
                    .map(|(_, _, guest)| guest.name)
                    .collect();
                if shown.iter().all(|name| current.contains(name)) {
                    Ok(())
                } else {
                    Err(conflict("The list has just changed. Read it again"))
                }
            });
            check
        })
    }
}

/// What one change did to the list. The names stay out of it: the answer is
/// kept for a repeated request.
#[derive(Serialize, JsonSchema)]
struct GuestReceipt {
    /// People who are invited now and were not before.
    added: u32,
    /// Names that were on the list already, or twice in the request.
    already: u32,
    /// People who are not invited any more.
    removed: u32,
    /// Number of invited people after the change.
    guests: u32,
    #[serde(skip)]
    targets: Vec<String>,
}

struct Add;

impl Operation for Add {
    type Input = AddGuests;
    type Output = GuestReceipt;
    const NAME: &'static str = "network.guest.add";
    const SUMMARY: &'static str = "Invite people by their Minecraft names";
    const DESCRIPTION: &'static str = "Adds up to 100 names. The list decides who joins while network.access.set says invited. A name belongs to the account that first joins with it, or at once to a player this network knows. After that a new name changes nothing for that person, and nobody else gets in with the old one. A network has at most 1000 invited people.";
    const CAPABILITY: &'static str = MANAGE;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

/// The invitations that these names still need.
fn missing(
    tx: &impl ReadTransaction,
    network: NetworkId,
    names: &[String],
) -> Result<Vec<(Place, String)>, ApiError> {
    if names.is_empty() || names.len() > GUEST_BATCH {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            format!("Send 1 to {GUEST_BATCH} names at a time."),
        ));
    }
    let wrong: Vec<_> = names
        .iter()
        .filter(|name| !is_player_name(name) && !super::marked_name(name, false))
        .map(|name| name.chars().take(32).collect::<String>())
        .collect();
    if !wrong.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            format!("These are no Minecraft names: {}", wrong.join(", ")),
        )
        .with_guidance("Use a Java name or the marked Bedrock name shown in the player list."));
    }
    let mut missing: Vec<(Place, String)> = Vec::new();
    for name in names {
        let key = (network, name.to_ascii_lowercase());
        let (place, listed) = match tx.get(NAMES, &key)? {
            Some(row) => (
                Place::Account(row.value),
                tx.get(GUESTS, &(network, row.value))?.is_some(),
            ),
            None => {
                let listed = tx.get(INVITED, &key)?.is_some();
                (Place::Name(key.1), listed)
            }
        };
        if !listed && missing.iter().all(|(other, _)| *other != place) {
            missing.push((place, name.clone()));
        }
    }
    if count(tx, network)? + missing.len() > GUEST_LIMIT {
        return Err(conflict(
            "A network can have at most 1000 invited people. Remove some first",
        ));
    }
    Ok(missing)
}

/// The same mark that other operations leave for a known player.
fn mark(
    tx: &impl ReadTransaction,
    network: NetworkId,
    place: &Place,
    id: OperationId,
) -> Result<String, ApiError> {
    if let Place::Account(player) = *place
        && let Some(row) = tx.get(PROFILES, &Subject { network, player })?
    {
        return Ok(row.value.reference.to_string());
    }
    Ok(id.to_string())
}

fn number(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

impl Mutation for Add {
    const HUMAN_CONFIRMATION: bool = true;
    const KEYED_FINGERPRINT: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &AddGuests,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let network = network(ctx)?;
        let new = missing(tx, network, &input.names)?.len();
        Ok(Preview {
            observed: Value::Null,
            impact: Impact {
                resources: vec![network.to_string()],
                changes: json!({"add": new, "already": input.names.len() - new}),
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: AddGuests,
        tx: &mut WriteTx,
    ) -> Result<GuestReceipt, ApiError> {
        let network = network(ctx)?;
        let new = missing(tx, network, &input.names)?;
        let added = new.len();
        let mut targets = Vec::with_capacity(added);
        for (place, name) in new {
            let invitation = Invitation {
                id: OperationId::generate(),
                name,
                invited_at: Timestamp::now(),
            };
            targets.push(mark(tx, network, &place, invitation.id)?);
            match place {
                Place::Name(name) => tx.put(INVITED, &(network, name), &invitation, Some(0))?,
                Place::Account(player) => {
                    tx.put(GUESTS, &(network, player), &invitation, Some(0))?
                }
            };
        }
        Ok(GuestReceipt {
            added: number(added),
            already: number(input.names.len() - added),
            removed: 0,
            guests: number(count(tx, network)?),
            targets,
        })
    }

    fn audit_target(output: &GuestReceipt, _: &Impact) -> String {
        target(output, Self::NAME)
    }
}

fn target(output: &GuestReceipt, name: &str) -> String {
    if output.targets.is_empty() {
        name.into()
    } else {
        resource_target(&output.targets)
    }
}

struct Remove;

impl Operation for Remove {
    type Input = RemoveGuest;
    type Output = GuestReceipt;
    const NAME: &'static str = "network.guest.remove";
    const SUMMARY: &'static str = "Take back the invitation of one person";
    const DESCRIPTION: &'static str = "Takes the name as network.guest.list shows it to you. Somebody who is online stays until they leave.";
    const CAPABILITY: &'static str = MANAGE;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

/// The invitations that this reader sees under the name. A hidden person can
/// share it with a second invitation, and then both go.
fn listed(
    ctx: &Context,
    tx: &impl ReadTransaction,
    network: NetworkId,
    name: &str,
) -> Result<Vec<(Place, OperationId)>, ApiError> {
    let visits_shown = ctx.principal.allows(VISITS);
    let found: Vec<_> = invitations(tx, network, visits_shown, Timestamp::now())?
        .into_iter()
        .filter(|(_, _, guest)| guest.name.eq_ignore_ascii_case(name))
        .map(|(place, id, _)| (place, id))
        .collect();
    if found.is_empty() {
        return Err(ApiError::new(
            ErrorCode::NotFound,
            "Nobody with this name is invited",
        ));
    }
    Ok(found)
}

impl Mutation for Remove {
    const KEYED_FINGERPRINT: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &RemoveGuest,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let network = network(ctx)?;
        let mut resources = Vec::new();
        for (place, id) in listed(ctx, tx, network, &input.name)? {
            resources.push(mark(tx, network, &place, id)?);
        }
        Ok(Preview {
            observed: Value::Null,
            impact: Impact {
                changes: json!({"remove": resources.len()}),
                // The plan does not tell which player of the list this is.
                resources: vec![resource_target(&resources)],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: RemoveGuest,
        tx: &mut WriteTx,
    ) -> Result<GuestReceipt, ApiError> {
        let network = network(ctx)?;
        let mut targets = Vec::new();
        for (place, id) in listed(ctx, tx, network, &input.name)? {
            targets.push(mark(tx, network, &place, id)?);
            match place {
                Place::Name(name) => tx.delete(INVITED, &(network, name), None)?,
                Place::Account(player) => tx.delete(GUESTS, &(network, player), None)?,
            };
        }
        Ok(GuestReceipt {
            added: 0,
            already: 0,
            removed: number(targets.len()),
            guests: number(count(tx, network)?),
            targets,
        })
    }

    fn audit_target(output: &GuestReceipt, _: &Impact) -> String {
        target(output, Self::NAME)
    }
}

/// Invitations as personal data: exported and erased with the player. They
/// have no date to expire on, because the owner decides how long they last.
pub(super) fn privacy() -> PrivacySource {
    fn pending(tx: &impl ReadTransaction, subject: Subject) -> Result<Option<String>, ApiError> {
        let Some(row) = tx.get(PROFILES, &subject)? else {
            return Ok(None);
        };
        let name = row.value.profile.name.to_ascii_lowercase();
        let listed = tx.get(INVITED, &(subject.network, name.clone()))?;
        Ok(listed.map(|_| name))
    }
    PrivacySource {
        table: GUESTS.name,
        related: &[INVITED.name, SENT_HOME.name],
        discover: |tx, subject| {
            Ok(guest(tx, subject)?
                || pending(tx, subject)?.is_some()
                || tx
                    .get(SENT_HOME, &(subject.network, subject.player))?
                    .is_some())
        },
        export: |tx, subject, _, _| {
            let mut row = tx.get(GUESTS, &(subject.network, subject.player))?;
            if row.is_none()
                && let Some(name) = pending(tx, subject)?
            {
                row = tx.get(INVITED, &(subject.network, name))?;
            }
            Ok(row.map(|row| json!(row.value)))
        },
        redact: |_, row| Ok(json!({"name": row["name"], "invited_at": row["invited_at"]})),
        erase: |tx, subject| {
            if let Some(name) = pending(tx, subject)? {
                tx.delete(INVITED, &(subject.network, name), None)?;
            }
            let key = (subject.network, subject.player);
            tx.delete(GUESTS, &key, None)?;
            tx.delete(SENT_HOME, &key, None)?;
            Ok(())
        },
        retain: |_, _, _, _| Ok(()),
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Get)?;
    registry.register_mutation(Set)?;
    registry.register_read(List)?;
    registry.register_mutation(Add)?;
    registry.register_mutation(Remove)
}

#[cfg(test)]
mod tests;
