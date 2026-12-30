//! A refresh starts independent reads together. Limit the number in flight so
//! the event streams, operator actions and the rest of the frame keep working.
//! Retain only the fields Home needs. Don't fetch private evidence, staff
//! notes or secret values to build an attention row.

use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_types::{
    AccountId, ApiError, ErrorCode, GroupId, NetworkId, OperationDescriptor, Scope, TicketId,
    Timestamp,
    insights::{Activity, CaseRow},
};
use dioxus::prelude::*;
use futures_util::{
    StreamExt,
    future::{self, LocalBoxFuture},
    stream,
};
use serde::Deserialize;
use serde_json::json;

use super::{changes, reports, support};
use crate::{
    control,
    instances::read,
    kraken,
    live::{Kept, memory::Memory},
    workspace::Session,
};

#[derive(Default)]
pub(super) struct Facts {
    pub groups: Option<Vec<Group>>,
    pub instances: Option<Vec<Instance>>,
    pub activity: Option<Activity>,
    pub directory: Option<Directory>,
    pub games: Option<Vec<Game>>,
    pub queues: Option<Queues>,
    pub rules: Option<WaitingRules>,
    pub support: Option<Vec<Ticket>>,
    pub previews: BTreeMap<TicketId, support::Preview>,
    pub reports: Option<Vec<CaseRow>>,
    pub report_details: reports::Summaries,
    // The navigation badge needs two numbers away from Home, never rows.
    pub waiting_count: Option<usize>,
    pub report_count: Option<usize>,
    pub reviews: Option<Vec<Proposal>>,
    pub maps: Option<Vec<Map>>,
    pub backup: Option<Backup>,
    pub accounts: Option<Vec<Account>>,
    pub tokens: Option<Vec<Token>>,
    pub can_audit: bool,
    pub changes: Option<changes::Changes>,
    pub blocked: BTreeSet<GroupId>,
    pub visited: bool,
    pub can_configure: bool,
    pub can_invite: bool,
    pub failures: BTreeSet<&'static str>,
    pub updated: BTreeMap<&'static str, Timestamp>,
    /// Everything on Home has been read.
    pub complete: bool,
    /// Everything that can need somebody has been read.
    pub counted: bool,
}

impl Facts {
    pub(super) fn leave_home(&mut self) {
        self.waiting_count = self.support.take().map(|rows| rows.len());
        self.report_count = self.reports.take().map(|rows| rows.len());
        self.previews.clear();
        self.report_details.clear();
    }

    pub(super) fn stale_since(&self) -> Option<Timestamp> {
        self.failures
            .iter()
            .filter_map(|label| self.updated.get(label))
            .min()
            .copied()
    }

    // One batch has independent answers and clocks. Moving a field through
    // Kept avoids cloning the other readings or holding a signal over I/O.
    fn apply<T>(
        &mut self,
        label: &'static str,
        field: fn(&mut Self) -> &mut Option<T>,
        result: Result<T, ApiError>,
    ) -> Result<(), ApiError> {
        let mut reading = Kept {
            value: field(self).take(),
            last_success: self.updated.get(label).copied(),
            error: None,
        };
        reading.update(result);
        *field(self) = reading.value;
        if let Some(at) = reading.last_success {
            self.updated.insert(label, at);
        } else {
            self.updated.remove(label);
        }
        if let Some(error) = reading.error {
            self.failures.insert(label);
            if error.code == ErrorCode::Unauthorized {
                return Err(error);
            }
        } else {
            self.failures.remove(label);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
pub(super) struct Group {
    pub id: GroupId,
    pub name: String,
    pub kind: String,
    pub target: u32,
}

#[derive(Deserialize)]
pub(super) struct Instance {
    pub group_id: GroupId,
    pub intent: String,
    pub phase: String,
    #[serde(default)]
    pub restarts: u32,
    #[serde(default)]
    pub canary: bool,
    #[serde(default)]
    pub retiring: bool,
    pub runtime: Option<Runtime>,
}

impl Instance {
    pub(super) fn assigned(&self) -> bool {
        !self.canary
            && !self.retiring
            && self.intent == "run"
            && !matches!(
                self.phase.as_str(),
                "failed" | "stopped" | "saving" | "draining"
            )
    }

    pub(super) fn serving(&self) -> Option<&Runtime> {
        // instance.list omits expired runtime observations. The last accepted
        // controller phase alone is not evidence that a player can join.
        self.runtime.as_ref().filter(|runtime| {
            self.assigned()
                && matches!(self.phase.as_str(), "ready" | "allocated")
                && matches!(runtime.phase.as_str(), "ready" | "serving")
        })
    }
}

#[derive(Deserialize)]
pub(super) struct Runtime {
    pub phase: String,
    pub connections: Option<u32>,
    pub participants: Option<u32>,
    pub game_phase: Option<String>,
    pub map: Option<String>,
    pub arena: Option<Arena>,
    pub metrics: Metrics,
}

#[derive(Deserialize)]
pub(super) struct Arena {
    pub matches: Vec<Round>,
}

#[derive(Deserialize)]
pub(super) struct Round {
    pub state: String,
    pub resets: u64,
}

#[derive(Deserialize)]
pub(super) struct Metrics {
    pub tps_milli: u32,
    pub tick_count: u64,
}

#[derive(Deserialize)]
pub(super) struct Queues {
    pub tickets: Vec<Waiting>,
    pub failures: BTreeMap<GroupId, serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
pub(super) struct Waiting {
    pub room: Option<GroupId>,
    pub detached: bool,
    pub connecting: bool,
}

/// How many players a round needs, from the settings of the waiting rooms.
#[derive(Deserialize)]
pub(super) struct WaitingRules {
    policy: Rooms,
}

#[derive(Deserialize)]
struct Rooms {
    #[serde(default)]
    rooms: Vec<Room>,
}

#[derive(Deserialize)]
struct Room {
    group: GroupId,
    minimum: u32,
}

impl WaitingRules {
    pub(super) fn minimum(&self, group: GroupId) -> Option<usize> {
        let room = self.policy.rooms.iter().find(|room| room.group == group)?;
        usize::try_from(room.minimum).ok()
    }
}

#[derive(Deserialize)]
pub(super) struct Directory {
    pub total: u64,
    pub players: Vec<Player>,
}

#[derive(Deserialize)]
pub(super) struct Player {
    pub reference: String,
    pub name: String,
}

#[derive(Clone, Deserialize)]
pub(super) struct Ticket {
    pub id: TicketId,
    pub player: String,
    pub waiting_since: Option<Timestamp>,
    pub unanswered: u32,
    #[serde(default)]
    pub last: u64,
}

#[derive(Deserialize)]
pub(super) struct Proposal {
    pub draft_id: String,
    pub environment: String,
    pub name: String,
}

#[derive(Deserialize)]
pub(super) struct Map {
    pub id: String,
    pub branches: BTreeMap<String, String>,
}

#[derive(Deserialize)]
pub(super) struct Game {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub template: String,
    pub tested: Option<bool>,
    pub published: bool,
    #[serde(skip)]
    pub detail: Option<Detail>,
}

#[derive(Clone, Deserialize)]
pub(super) struct Candidate {
    pub world: String,
}

#[derive(Clone, Deserialize)]
pub(super) struct Detail {
    pub candidate: Option<Candidate>,
    pub live: Option<Deployment>,
    pub releasable: bool,
    pub draft_id: Option<String>,
    pub release_id: Option<String>,
}

#[derive(Clone, Deserialize)]
pub(super) struct Deployment {
    pub group_id: GroupId,
    pub release_id: Option<String>,
    pub state: String,
    pub host: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct BackupConfig {
    pub enabled: bool,
}

#[derive(Deserialize)]
pub(super) struct Backup {
    pub config: Option<BackupConfig>,
    pub suspended: bool,
    pub unsatisfied: Vec<String>,
    pub last_failure: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
pub(super) struct Token {
    pub label: String,
    pub scope: Option<Scope>,
    pub expires_at: Timestamp,
    pub revoked_at: Option<Timestamp>,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Account {
    pub id: AccountId,
    pub display_name: String,
    pub state: String,
    pub assignments: Vec<Assignment>,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Assignment {
    pub scope: Option<Scope>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Access {
    pub reads: BTreeSet<String>,
    pub actions: BTreeSet<String>,
}

const READS: &[&str] = &[
    "group.list",
    "instance.list",
    "group.scaling.plan",
    "queue.inspect",
    "queue.settings.get",
    "map.list",
    "game.list",
    "game.get",
    "support.list",
    "support.get",
    "insights.cases",
    "moderation.case.list",
    "player.resolve",
    "insights.activity",
    "player.directory",
    "kraken.environment.list",
    "kraken.draft.list",
    "backup.status",
    "account.list",
    "audit.query",
    "token.list",
];

const ACTIONS: &[&str] = &[
    "group.create",
    "game.scaffold",
    "support.reply",
    "kraken.review.approve",
    "backup.configure",
    "account.create",
];

impl Access {
    pub(super) fn new(catalog: &[OperationDescriptor]) -> Self {
        let mut access = Self::default();
        for op in catalog {
            if !op.supports_plan && READS.contains(&op.name.as_str()) {
                access.reads.insert(op.name.clone());
            } else if op.supports_plan && ACTIONS.contains(&op.name.as_str()) {
                access.actions.insert(op.name.clone());
            }
        }
        access
    }

    fn installation(&self) -> bool {
        ["backup.status", "account.list", "audit.query", "token.list"]
            .iter()
            .any(|op| self.reads.contains(*op))
    }
}

/// A task owns its request. Cancelling the round drops all in-flight futures.
/// Never hold a signal borrow across an await, including a paged read.
struct Batch<'a> {
    memory: Memory,
    facts: Signal<Facts>,
    access: &'a Access,
    jobs: Vec<LocalBoxFuture<'a, Result<(), ApiError>>>,
}

impl<'a> Batch<'a> {
    fn new(memory: Memory, facts: Signal<Facts>, access: &'a Access) -> Self {
        Self {
            memory,
            facts,
            access,
            jobs: vec![],
        }
    }

    fn add<T: 'a>(
        &mut self,
        op: &str,
        label: &'static str,
        request: impl Future<Output = Result<T, ApiError>> + 'a,
        field: fn(&mut Facts) -> &mut Option<T>,
    ) {
        if self.access.reads.contains(op) {
            let mut facts = self.facts;
            let memory = self.memory;
            self.jobs.push(Box::pin(async move {
                let result = request.await;
                memory.access(label, &result);
                facts.write().apply(label, field, result)
            }));
        }
    }

    async fn run(self, slots: usize) -> Result<(), ApiError> {
        let mut reads = stream::iter(self.jobs).buffer_unordered(slots);
        while let Some(done) = reads.next().await {
            done?;
        }
        Ok(())
    }
}

async fn games(
    client: &Client,
    access: &Access,
    facts: Signal<Facts>,
) -> Result<Vec<Game>, ApiError> {
    let games: Vec<Game> = control::list(client, "game.list", json!({})).await?;
    if !access.reads.contains("game.get") || !access.reads.contains("group.list") {
        return Ok(games);
    }
    // A published release need not be open. Its live group and the validity
    // of the current test evidence are only available from game.get.
    let mut details = stream::iter(games)
        .map(|mut game| async move {
            if game.published || game.tested == Some(true) {
                match read(client, "game.get", &json!({"key": game.key})).await {
                    Ok(detail) => game.detail = Some(detail),
                    Err(error) if error.code == ErrorCode::Unauthorized => return Err(error),
                    Err(error) => {
                        if !matches!(error.code, ErrorCode::Forbidden | ErrorCode::NotFound) {
                            game.detail = facts
                                .peek()
                                .games
                                .as_deref()
                                .unwrap_or_default()
                                .iter()
                                .find(|old| {
                                    old.key == game.key
                                        && old.published == game.published
                                        && old.tested == game.tested
                                })
                                .and_then(|old| old.detail.clone());
                        }
                        return Ok((game, false));
                    }
                }
            }
            Ok::<_, ApiError>((game, true))
        })
        .buffered(2);
    let mut out = vec![];
    let mut complete = true;
    while let Some(result) = details.next().await {
        let (game, known) = result?;
        out.push(game);
        complete &= known;
    }
    record(facts, "game versions", complete);
    Ok(out)
}

async fn reviews(client: &Client) -> Result<Vec<Proposal>, ApiError> {
    let environments = kraken::collect(client, "kraken.environment.list", json!({})).await?;
    let mut reviews = vec![];
    for environment in environments {
        let input = json!({"environment": environment["name"]});
        for draft in kraken::collect(client, "kraken.draft.list", input).await? {
            if draft["status"] == "in_review" {
                reviews.push(serde_json::from_value(draft).map_err(|_| {
                    ApiError::new(
                        ErrorCode::Internal,
                        "Could not read a change awaiting review",
                    )
                })?);
            }
        }
    }
    Ok(reviews)
}

pub(super) fn record(mut facts: Signal<Facts>, label: &'static str, success: bool) {
    if success {
        let mut data = facts.write();
        data.updated.insert(label, Timestamp::now());
        data.failures.remove(label);
    } else {
        facts.write().failures.insert(label);
    }
}

/// Read everything together on entry and retry. Thereafter alternate
/// activity with the two sets of slower-changing information. Each minute
/// includes one activity read and at most one of the larger batches.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Pass {
    Initial,
    Activity,
    Places,
    Maintenance,
    /// Only the two lists of waiting people, after somebody was answered.
    Inbox,
}

/// How much of Home is on screen.
#[derive(Clone, Copy)]
pub(super) struct Depth {
    /// Home itself is open, not just its number in the menu.
    pub whole: bool,
    /// The first steps are open.
    pub steps: bool,
}

pub(super) const INTERVAL_MS: u32 = 30_000;
pub(super) const ELSEWHERE_MS: u32 = 60_000;
pub(super) const BACKGROUND: [Pass; 4] = [
    Pass::Activity,
    Pass::Places,
    Pass::Activity,
    Pass::Maintenance,
];

impl Pass {
    fn activity(self) -> bool {
        matches!(self, Self::Initial | Self::Activity)
    }
    fn inbox(self) -> bool {
        self.activity() || self == Self::Inbox
    }
    fn places(self) -> bool {
        matches!(self, Self::Initial | Self::Places)
    }
    fn maintenance(self) -> bool {
        matches!(self, Self::Initial | Self::Maintenance)
    }
}

async fn network_reads(
    memory: Memory,
    client: &Client,
    network: NetworkId,
    access: &Access,
    mut facts: Signal<Facts>,
    whole: bool,
    pass: Pass,
) -> Result<(), ApiError> {
    let scope = json!({"network_id":network});
    let empty = json!({});
    let directory = json!({"limit":100});
    let mut batch = Batch::new(memory, facts, access);
    if pass.activity() {
        batch.add(
            "instance.list",
            "server health",
            control::list(client, "instance.list", scope.clone()),
            |s| &mut s.instances,
        );
        if whole {
            batch.add(
                "insights.activity",
                "player counts",
                read(client, "insights.activity", &empty),
                |s| &mut s.activity,
            );
        }
        batch.add(
            "queue.inspect",
            "waiting players",
            read(client, "queue.inspect", &scope),
            |s| &mut s.queues,
        );
        if whole && !access.reads.contains("insights.activity") {
            batch.add(
                "player.directory",
                "online players",
                read(client, "player.directory", &directory),
                |s| &mut s.directory,
            );
        }
    }
    if pass.inbox() {
        let tickets = control::list::<Ticket>(
            client,
            "support.list",
            json!({"show":"waiting_for_staff","limit":200}),
        );
        let reports = control::list::<CaseRow>(client, "insights.cases", empty.clone());
        if whole {
            batch.add("support.list", "support", tickets, |s| &mut s.support);
            batch.add("insights.cases", "reports", reports, |s| &mut s.reports);
        } else {
            batch.add(
                "support.list",
                "support",
                async move { tickets.await.map(|rows| rows.len()) },
                |s| &mut s.waiting_count,
            );
            batch.add(
                "insights.cases",
                "reports",
                async move { reports.await.map(|rows| rows.len()) },
                |s| &mut s.report_count,
            );
        }
    }
    if pass.places() {
        batch.add(
            "group.list",
            "servers",
            control::list(client, "group.list", scope.clone()),
            |s| &mut s.groups,
        );
        batch.add("game.list", "games", games(client, access, facts), |s| {
            &mut s.games
        });
        if whole && access.reads.contains("queue.inspect") {
            batch.add(
                "queue.settings.get",
                "waiting rules",
                read(client, "queue.settings.get", &scope),
                |s| &mut s.rules,
            );
        }
        if whole && access.reads.contains("instance.list") {
            batch.add(
                "map.list",
                "map pictures",
                control::list(client, "map.list", empty.clone()),
                |s| &mut s.maps,
            );
        }
    }
    if pass.maintenance()
        && access.actions.contains("kraken.review.approve")
        && access.reads.contains("kraken.environment.list")
    {
        batch.add(
            "kraken.draft.list",
            "content reviews",
            reviews(client),
            |s| &mut s.reviews,
        );
    }
    batch.run(5).await?;
    // Reading a message marks it as delivered, so only Home may do it.
    if !whole || !pass.inbox() {
        return Ok(());
    }
    let need_directory = {
        let data = facts.peek();
        data.activity.as_ref().is_none_or(|a| {
            a.online > 0
                && (data
                    .support
                    .as_ref()
                    .is_some_and(|tickets| !tickets.is_empty())
                    || data.reports.as_ref().is_some_and(|cases| !cases.is_empty()))
        })
    };
    if !need_directory {
        let mut data = facts.write();
        data.directory = None;
        data.failures.remove("online players");
    } else if access.reads.contains("insights.activity") {
        let mut names = Batch::new(memory, facts, access);
        names.add(
            "player.directory",
            "online players",
            read(client, "player.directory", &directory),
            |s| &mut s.directory,
        );
        names.run(1).await?;
    }
    support::refresh(memory, client, access, facts).await?;
    reports::refresh(memory, client, access, facts).await
}

async fn installation_reads(
    client: Option<Client>,
    session: Session,
    access: &Access,
    mut facts: Signal<Facts>,
    Depth {
        whole,
        steps: setup,
    }: Depth,
) -> Result<(), ApiError> {
    let network = session.network;
    let memory = session.memory;
    if !access.installation() && network.is_none() {
        return Ok(());
    }
    // Discovery for a network includes network-only grants. Those do not
    // authorize global audit, account, backup or token inspection.
    let Some(client) = client else {
        return Ok(());
    };
    let global;
    let access = if network.is_some() {
        let answer = client.discover().await;
        memory.access("installation access", &answer);
        match answer {
            Ok(ops) => {
                global = Access::new(&ops);
                record(facts, "installation access", true);
                &global
            }
            Err(error) if error.code == ErrorCode::Unauthorized => return Err(error),
            Err(error) => {
                record(facts, "installation access", false);
                if error.code != ErrorCode::Forbidden {
                    return Ok(());
                }
                facts.write().updated.remove("installation access");
                global = Access::default();
                &global
            }
        }
    } else {
        access
    };
    {
        let mut data = facts.write();
        data.can_configure = access.actions.contains("backup.configure");
        data.can_invite = access.actions.contains("account.create");
        data.can_audit = access.reads.contains("audit.query");
        if !data.can_audit {
            data.changes = None;
            data.failures.remove("changes");
        }
        if !access.reads.contains("account.list") || !(setup || data.can_audit) {
            data.accounts = None;
            data.failures.remove("team");
        }
        if !access.reads.contains("backup.status") {
            data.backup = None;
            data.failures.remove("backups");
        }
        if !access.reads.contains("token.list") {
            data.tokens = None;
            data.failures.remove("token expiry");
        }
    }
    let empty = json!({});
    let mut batch = Batch::new(memory, facts, access);
    let legacy = facts.peek().changes.as_ref().is_some_and(|c| c.legacy);
    if whole {
        batch.add(
            "audit.query",
            "changes",
            changes::page(&client, network, None, legacy, changes::RECENT),
            |s| &mut s.changes,
        );
    }
    if setup || whole && access.reads.contains("audit.query") {
        batch.add(
            "account.list",
            "team",
            control::list(&client, "account.list", empty.clone()),
            |s| &mut s.accounts,
        );
    }
    batch.add(
        "backup.status",
        "backups",
        read(&client, "backup.status", &empty),
        |s| &mut s.backup,
    );
    batch.add(
        "token.list",
        "token expiry",
        control::list(&client, "token.list", empty.clone()),
        |s| &mut s.tokens,
    );
    batch.run(2).await
}

#[derive(Deserialize)]
struct Forecast {
    plan: Placement,
}
#[derive(Deserialize)]
struct Placement {
    blocked: Vec<String>,
}

/// The directory does not explain an unmet target. Ask for forecasts only
/// where a process is actually missing, never for every healthy server.
async fn placement(
    client: &Client,
    network: NetworkId,
    mut facts: Signal<Facts>,
) -> Result<(), ApiError> {
    let missing: Vec<_> = {
        let data = facts.peek();
        let Some((groups, instances)) = data.groups.as_ref().zip(data.instances.as_ref()) else {
            return Ok(());
        };
        groups
            .iter()
            .filter(|g| {
                instances
                    .iter()
                    .filter(|i| i.group_id == g.id && i.assigned())
                    .count()
                    < g.target as usize
            })
            .map(|g| g.id)
            .collect()
    };
    let mut blocked = BTreeSet::new();
    let mut complete = true;
    for id in missing {
        let input = json!({"network_id": network, "group_id":id});
        match read::<Forecast>(client, "group.scaling.plan", &input).await {
            Ok(status) if !status.plan.blocked.is_empty() => {
                blocked.insert(id);
            }
            Ok(_) => {}
            Err(error) if error.code == ErrorCode::Unauthorized => return Err(error),
            Err(error) => {
                if error.code != ErrorCode::Forbidden && facts.peek().blocked.contains(&id) {
                    blocked.insert(id);
                }
                complete = false;
            }
        }
    }
    facts.write().blocked = blocked;
    record(facts, "server capacity", complete);
    Ok(())
}

pub(super) async fn refresh(
    session: Session,
    installation: Option<Client>,
    access: &Access,
    mut facts: Signal<Facts>,
    detail: Depth,
    pass: Pass,
) -> Result<(), ApiError> {
    let client = session.client.peek().clone();
    let network = async move {
        let Some(network) = session.network else {
            return Ok(());
        };
        network_reads(
            session.memory,
            &client,
            network,
            access,
            facts,
            detail.whole,
            pass,
        )
        .await?;
        if pass.activity() && access.reads.contains("group.scaling.plan") {
            placement(&client, network, facts).await?;
        }
        if pass.activity()
            && detail.steps
            && access.reads.contains("insights.activity")
            && !facts.peek().visited
        {
            let lobbies: Vec<_> = facts
                .peek()
                .groups
                .iter()
                .flatten()
                .filter(|g| g.kind == "lobby")
                .map(|g| g.id)
                .collect();
            for id in lobbies {
                let input = json!({"group":id, "range":"90d"});
                match read::<Activity>(&client, "insights.activity", &input).await {
                    Ok(data) if data.peak > 0 => {
                        facts.write().visited = true;
                        break;
                    }
                    Err(error) if error.code == ErrorCode::Unauthorized => return Err(error),
                    _ => {}
                }
            }
        }
        Ok(())
    };
    if pass.maintenance() {
        future::try_join(
            network,
            installation_reads(installation, session, access, facts, detail),
        )
        .await?;
    } else {
        network.await?;
    }
    if pass != Pass::Inbox {
        let mut data = facts.write();
        data.counted = true;
        data.complete |= detail.whole;
    }
    Ok(())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn one_activity_and_one_background_batch_share_each_quiet_minute() {
        assert!(Pass::Initial.activity() && Pass::Initial.places() && Pass::Initial.maintenance());
        let per_minute = 60_000_usize.div_ceil(INTERVAL_MS as usize);
        for offset in 0..BACKGROUND.len() {
            let passes = BACKGROUND.into_iter().cycle().skip(offset).take(per_minute);
            assert_eq!(passes.clone().filter(|pass| pass.activity()).count(), 1);
            assert_eq!(
                passes
                    .filter(|pass| pass.maintenance() || pass.places())
                    .count(),
                1
            );
        }
        assert!(BACKGROUND.iter().any(|pass| pass.places()));
        assert!(BACKGROUND.iter().any(|pass| pass.maintenance()));
    }

    #[test]
    fn only_a_revoked_read_clears_the_previous_answer_on_home() {
        let mut facts = Facts::default();
        let apply = |facts: &mut Facts, result| {
            facts.apply("team", |s| &mut s.accounts, result).unwrap();
        };
        apply(&mut facts, Ok(vec![]));
        let at = facts.updated["team"];
        for code in [ErrorCode::Unavailable, ErrorCode::RateLimited] {
            apply(&mut facts, Err(ApiError::new(code, "Retry later")));
            assert!(facts.accounts.is_some());
            assert_eq!(facts.stale_since(), Some(at));
        }
        apply(&mut facts, Ok(vec![]));
        assert!(facts.failures.is_empty() && facts.stale_since().is_none());
        apply(
            &mut facts,
            Err(ApiError::new(ErrorCode::Forbidden, "Access removed")),
        );
        assert!(facts.accounts.is_none() && facts.stale_since().is_none());
    }

    #[tokio::test]
    async fn one_failed_read_keeps_successes_and_a_missing_grant_never_polls_the_request() {
        let mut dom = VirtualDom::new(|| {
            let facts = use_signal(Facts::default);
            let called = use_hook(|| Rc::new(Cell::new(false)));
            use_future(move || {
                let called = called.clone();
                async move {
                    let access = Access {
                        reads: BTreeSet::from(["group.list".into(), "instance.list".into()]),
                        ..Default::default()
                    };
                    let mut batch = Batch::new(Memory::new(), facts, &access);
                    batch.add("group.list", "servers", async { Ok(vec![]) }, |s| {
                        &mut s.groups
                    });
                    batch.add(
                        "instance.list",
                        "server health",
                        async { Err(ApiError::new(ErrorCode::Unavailable, "No reading")) },
                        |s| &mut s.instances,
                    );
                    batch.add(
                        "account.list",
                        "team",
                        async {
                            called.set(true);
                            Ok(vec![])
                        },
                        |s| &mut s.accounts,
                    );
                    batch.run(2).await.unwrap();
                    assert!(!called.get());
                    let mut observed = facts;
                    observed.write().complete = true;
                }
            });
            let data = facts.read();
            rsx! {
                if data.complete {
                    if data.groups.is_some() && data.instances.is_none() && data.accounts.is_none()
                        && data.failures == BTreeSet::from(["server health"]) {
                        "Kept servers"
                    } else { "Unexpected readings" }
                }
            }
        });
        dom.rebuild_in_place();
        let html = crate::route_tests::settle(&mut dom, "the completed round", |html| {
            html.contains("Kept servers") || html.contains("Unexpected readings")
        })
        .await;
        assert!(html.contains("Kept servers"));
    }
}
