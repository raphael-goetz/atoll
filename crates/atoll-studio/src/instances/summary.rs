//! A server's current state is about the copies still doing work. Historical
//! assignments stay addressable and in history, but contribute no load.
use atoll_client::Client;
use atoll_types::{ApiError, Timestamp};
use atoll_ui::{Status, format_number, page::Mood};
use dioxus::prelude::*;

use super::{GroupInfo, Replica};
use crate::{
    control::{self, Intent, Phase, Policy},
    words,
};

// One poller owns this cache for one network and set of read permissions.
// Player counts change much faster than game titles do.
#[derive(Default)]
pub(super) struct Titles {
    names: words::ServerNames,
    loaded: Option<Timestamp>,
}

impl Titles {
    fn due(&self, now: Timestamp) -> bool {
        self.loaded
            .and_then(|at| now.duration_since(at))
            .is_none_or(|age| age.as_secs() >= 60)
    }

    pub(super) async fn get<'a>(
        &mut self,
        client: &Client,
        groups: impl IntoIterator<Item = &'a str>,
    ) -> Result<&words::ServerNames, ApiError> {
        if self.due(Timestamp::now()) {
            self.names = words::ServerNames::load(client, groups).await?;
            self.loaded = Some(Timestamp::now());
        }
        Ok(&self.names)
    }
}

#[test]
fn ordinary_status_refreshes_reuse_the_names_for_a_minute() {
    let start = Timestamp::now();
    let mut titles = Titles::default();
    assert!(titles.due(start));
    titles.loaded = Some(start);
    let later = |seconds| {
        start
            .checked_add(std::time::Duration::from_secs(seconds))
            .unwrap()
    };
    assert!(!titles.due(later(59)));
    assert!(titles.due(later(60)));
}

#[derive(Clone, PartialEq)]
pub(crate) struct GroupRow {
    pub group: GroupInfo,
    pub(super) key: String,
    pub replicas: Vec<Replica>,
    pub desired: u32,
    /// Set only when a game's own deployment names this server.
    pub(super) game: Option<words::ServedGame>,
}

impl GroupRow {
    pub(crate) fn new(group: GroupInfo, mut replicas: Vec<Replica>, now: Timestamp) -> Self {
        // Keep the controller's order within the two sections. Copy names
        // are independent of this order and of the selected tab.
        replicas.sort_by_key(|r| r.base.phase.terminal());
        let allocated = replicas
            .iter()
            .filter(|r| r.running() && r.base.phase == Phase::Allocated)
            .count() as u32;
        let desired = group
            .target
            .unwrap_or_else(|| control::desired(group.policy, group.manual, allocated, now));
        Self {
            key: group.name.clone(),
            group,
            replicas,
            desired,
            game: None,
        }
    }

    pub(super) fn named(mut self, names: &words::ServerNames) -> Self {
        self.game = names.game(self.group.id).cloned();
        self.group.name = match &self.game {
            // Both servers of a game can be in the list at the same time.
            Some(game) if game.private => format!("{} (private copy)", game.name),
            Some(game) => game.name.clone(),
            None => self.key.clone(),
        };
        self
    }

    /// The kind beside the name, unless the name already says it.
    pub(super) fn tag(&self) -> Option<&str> {
        match &self.game {
            Some(game) => (!game.private).then_some("Game"),
            None => self
                .group
                .kind
                .as_deref()
                .map(words::kind)
                .filter(|kind| !kind.eq_ignore_ascii_case(&self.group.name)),
        }
    }

    pub(super) fn running(&self) -> u32 {
        self.replicas
            .iter()
            .filter(|r| r.running() && !r.canary && !r.retiring)
            .count() as u32
    }

    pub(super) fn idle_seats(&self) -> Option<u64> {
        self.replicas
            .iter()
            .filter(|r| r.status() == Status::Healthy && !r.canary && !r.retiring)
            .map(|r| {
                Some(u64::from(
                    self.group.capacity.players.saturating_sub(r.connections()?),
                ))
            })
            .sum()
    }

    pub(super) fn players(&self) -> Option<u64> {
        self.replicas
            .iter()
            .filter(|r| !r.base.phase.terminal())
            .map(|r| r.connections().map(u64::from))
            .sum()
    }

    pub(super) fn occupancy(&self) -> String {
        occupancy(
            self.players(),
            u64::from(self.running()) * u64::from(self.seats()),
        )
    }

    /// The rules of a game decide who gets in. The connection limit of its
    /// server is a technical fact, so it never stands beside the players.
    fn seats(&self) -> u32 {
        if self.game.is_some() {
            0
        } else {
            self.group.capacity.players
        }
    }

    /// Players in words, for the whole server or for one of its copies.
    pub(super) fn audience(&self, copy: Option<&Replica>) -> String {
        let (players, seats) = match copy {
            Some(copy) => (copy.connections().map(u64::from), u64::from(self.seats())),
            None => (
                self.players(),
                u64::from(self.running()) * u64::from(self.seats()),
            ),
        };
        match players {
            None => "Player count unavailable".into(),
            Some(0) if seats == 0 => "Nobody on it".into(),
            Some(1) if seats == 0 => "1 player".into(),
            _ => format!("{} players", occupancy(players, seats)),
        }
    }

    // A slow copy must be visible even when the average looks healthy.
    pub(super) fn speed(&self) -> Option<u32> {
        self.replicas.iter().filter_map(Replica::speed).min()
    }

    pub(super) fn sleeping(&self) -> bool {
        self.desired == 0
            && self.replicas.iter().all(|r| r.base.phase.terminal())
            && matches!(self.group.policy, Policy::ReadyBuffer { ready: 0, .. })
            && !self
                .group
                .manual
                .is_some_and(|m| m.expires_at > Timestamp::now())
    }

    pub(super) fn status(&self) -> Status {
        let healthy = self
            .replicas
            .iter()
            .filter(|r| r.status() == Status::Healthy && !r.canary && !r.retiring)
            .count() as u32;
        if self.desired == 0 && self.replicas.iter().all(|r| r.base.phase.terminal()) {
            Status::Offline
        } else if healthy >= self.desired && healthy > 0 {
            Status::Healthy
        } else if self.replicas.iter().any(|r| r.status() == Status::Starting) {
            Status::Starting
        } else if self
            .replicas
            .iter()
            .any(|r| !r.base.phase.terminal() && r.base.intent != Intent::Run)
        {
            Status::Syncing
        } else if self
            .replicas
            .iter()
            .any(|r| r.status() == Status::Failed && r.revision == self.group.revision)
        {
            Status::Failed
        } else {
            Status::Degraded
        }
    }

    pub(super) fn state(&self) -> (Mood, &'static str) {
        if let Some(update) = self.group.rollout.as_ref().filter(|u| u.pending()) {
            return match update.status.as_str() {
                "halted" => (Mood::Bad, "Update stopped"),
                "rolling_back" | "restoring" => (Mood::Attention, "Going back to the last version"),
                _ => (Mood::Idle, "Updating"),
            };
        }
        match self.status() {
            Status::Offline if self.sleeping() => (Mood::Idle, "Asleep"),
            Status::Offline => phase("stopped"),
            Status::Healthy => running_state(self.players(), self.speed()),
            Status::Starting => phase("starting"),
            Status::Syncing => phase("draining"),
            Status::Failed => (Mood::Bad, "Failed to start"),
            _ if self.running() == 0 => (Mood::Attention, "Waiting to start"),
            _ => (Mood::Attention, "Missing a report"),
        }
    }

    pub(super) fn name(&self, copy: &Replica) -> String {
        let running = self
            .replicas
            .iter()
            .filter(|r| r.running() && !r.canary && !r.retiring)
            .map(|r| r.base.id);
        words::copy_name(&self.group.name, copy.base.id, running)
    }
}

pub(super) fn occupancy(players: Option<u64>, seats: u64) -> String {
    match players {
        None => "Unknown".into(),
        Some(n) if seats == 0 => format_number(n),
        Some(n) => format!("{} of {}", format_number(n), format_number(seats)),
    }
}

impl Replica {
    pub(super) fn speed(&self) -> Option<u32> {
        let metrics = &self.base.runtime.as_ref()?.metrics;
        (self.status() == Status::Healthy && metrics.tick_count >= 2).then_some(metrics.tps_milli)
    }

    pub(super) fn state(&self) -> (Mood, &'static str) {
        if !self.base.phase.terminal() {
            if self.base.intent == Intent::Stop {
                return (Mood::Idle, "Stopping");
            }
            if self.retiring || self.base.intent == Intent::Drain {
                return phase("draining");
            }
        }
        if self.canary && self.running() {
            return (Mood::Idle, "Checking the new version");
        }
        match self.status() {
            Status::Healthy => running_state(self.connections().map(u64::from), self.speed()),
            Status::Failed => phase("failed"),
            Status::Offline => phase("stopped"),
            Status::Unknown => (Mood::Attention, "No current report"),
            _ if self.base.phase == Phase::Saving => phase("saving"),
            Status::Syncing => phase("draining"),
            _ if self.base.phase == Phase::Pending => phase("pending"),
            _ if matches!(self.base.phase, Phase::Assigned | Phase::Preparing) => {
                phase("preparing")
            }
            _ => phase("starting"),
        }
    }
}

/// Nothing to say in words: it runs, and at full speed.
pub(super) fn ordinary(mood: Mood) -> bool {
    mood == Mood::Good
}

/// A coloured square. Its meaning shows on hover and stands beside it for
/// screen readers, unless `spoken` words nearby already say it.
#[component]
pub(super) fn Square(mood: Mood, text: String, #[props(default)] spoken: bool) -> Element {
    let tone = match mood {
        Mood::Good => "good",
        Mood::Attention => "attention",
        Mood::Bad => "bad",
        Mood::Idle => "idle",
    };
    rsx! {
        span { class:"servers-square", title:text.clone(),
            span { class:"ui-state-text", "data-mood":tone, aria_hidden:"true" }
            if !spoken { span { class:"ui-sr-only", "{text}" } }
        }
    }
}

fn phase(key: &str) -> (Mood, &'static str) {
    let (label, mood) = words::phase(key);
    (mood, label)
}

fn running_state(players: Option<u64>, speed: Option<u32>) -> (Mood, &'static str) {
    if let Some(rate) = speed.filter(|rate| *rate <= 19_000) {
        (Mood::Attention, speed_label(rate))
    } else if players == Some(0) {
        phase("ready")
    } else {
        phase("running")
    }
}

pub(super) fn speed_label(milli: u32) -> &'static str {
    crate::words::speed(f64::from(milli) / 1000.)
}

pub(super) fn ticks(milli: u32) -> String {
    let ticks = format!("{:.1}", f64::from(milli) / 1000.);
    ticks.trim_end_matches(".0").to_owned()
}

pub(super) fn kind(group: &GroupInfo) -> &str {
    crate::words::kind(group.kind.as_deref().unwrap_or("Server"))
}
