//! Derive Home from authorized observations. Missing readings are not zeroes.

use std::{collections::BTreeMap, time::Duration};

use atoll_types::{GroupId, NetworkId, Scope, Timestamp};
use atoll_ui::{Glyph, format_number, format_quantity};

use super::data::{Access, Facts, Game, Group, Instance, Runtime};
use crate::{Route, live::JoinAddress};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Priority {
    Waiting,
    Broken,
    Slow,
    Other,
}

#[derive(Clone, PartialEq)]
pub(super) struct Need {
    pub priority: Priority,
    pub icon: Glyph,
    pub title: String,
    pub excerpt: Option<String>,
    pub detail: String,
    pub button: &'static str,
    pub command: String,
    pub href: String,
    pub since: Option<Timestamp>,
}

impl Need {
    pub(super) fn names_fault(&self) -> bool {
        matches!(self.priority, Priority::Broken | Priority::Slow)
    }

    fn new(
        priority: Priority,
        icon: Glyph,
        title: impl Into<String>,
        detail: impl Into<String>,
        button: &'static str,
        command: Option<String>,
        route: Route,
    ) -> Self {
        Self {
            priority,
            icon,
            title: title.into(),
            excerpt: None,
            detail: detail.into(),
            button,
            command: command.unwrap_or_else(|| button.into()),
            href: route.to_string(),
            since: None,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Place {
    pub lobby: bool,
    pub name: String,
    pub href: String,
    pub detail: String,
    pub address: Option<String>,
    pub local_only: bool,
    pub template: String,
    pub round: Option<String>,
    pub picture: Option<(String, String)>,
}

#[derive(Default)]
pub(super) struct Home {
    pub needs: Vec<Need>,
    pub open: Vec<Place>,
    pub servers: Option<usize>,
    pub games: Option<usize>,
    pub starting: bool,
    pub running: usize,
    pub lobby_visited: bool,
    pub unknown: bool,
}

impl Home {
    pub(super) fn title(&self) -> String {
        match self.needs.as_slice() {
            [one] if one.names_fault() => one.title.clone(),
            [one] if one.priority == Priority::Waiting => "A player needs you".into(),
            [_, _, ..] => {
                format!("{} things need you", format_number(self.needs.len()))
            }
            [_] => "One thing needs you".into(),
            [] if self.starting => "Atoll is starting your servers".into(),
            [] if self.servers == Some(0) => "Start your first server".into(),
            [] if self.unknown => "Home".into(),
            [] if self.running > 0 => "All is well.".into(),
            [] if self.servers.is_some() => "Your servers are asleep".into(),
            [] => "Home".into(),
        }
    }

    pub(super) fn new(
        facts: &Facts,
        access: &Access,
        network: Option<NetworkId>,
        join: Option<&JoinAddress>,
        now: Timestamp,
    ) -> Self {
        let mut home = Self {
            unknown: !facts.failures.is_empty(),
            ..Default::default()
        };
        if let Some(id) = network {
            home.staff(facts, access, id);
            home.servers(facts, id, join);
            home.content(facts, id);
        }
        home.installation(facts, network, now);
        home.needs.sort_by_key(|need| (need.priority, need.since));
        home.open
            .sort_by(|a, b| (!a.lobby, &a.name).cmp(&(!b.lobby, &b.name)));
        home
    }

    fn staff(&mut self, data: &Facts, access: &Access, network: NetworkId) {
        let players: BTreeMap<_, _> = data
            .directory
            .iter()
            .flat_map(|d| &d.players)
            .map(|p| (p.reference.as_str(), p.name.as_str()))
            .collect();
        for ticket in data.support.iter().flatten() {
            let Some(since) = ticket.waiting_since else {
                continue;
            };
            let preview = data
                .previews
                .get(&ticket.id)
                .filter(|p| access.reads.contains("support.get") && p.matches(ticket));
            let player = players
                .get(ticket.player.as_str())
                .copied()
                .or_else(|| preview.and_then(|p| p.name.as_deref()));
            let name = player.unwrap_or("A player");
            let reply = access.actions.contains("support.reply");
            let mut item = Need::new(
                Priority::Waiting,
                Glyph::Bell,
                format!("{name} is waiting for an answer"),
                format_quantity(
                    ticket.unanswered as usize,
                    "unanswered message",
                    "unanswered messages",
                ),
                if reply { "Answer" } else { "View support" },
                Some(match (reply, player) {
                    (true, Some(name)) => format!("Answer {name}"),
                    (true, None) => "Answer a player".into(),
                    (false, Some(name)) => format!("Read {name}’s message"),
                    (false, None) => "Read a player’s message".into(),
                }),
                Route::Support {
                    network: Some(network.to_string()),
                    case: Some(ticket.id.to_string()),
                },
            );
            if let Some(preview) = preview {
                item.title = name.to_owned();
                item.detail.clear();
                item.excerpt = Some(preview.body.clone());
            }
            item.since = Some(since);
            self.needs.push(item);
        }
        if let Some(reports) = &data.reports {
            for report in reports {
                let summary = data.report_details.get(&report.id);
                let player = summary.and_then(|s| s.name.as_deref());
                let name = player.unwrap_or("A player");
                let reason = summary
                    .map(|s| s.reason.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(if report.claimed {
                        "A moderator is looking into it."
                    } else {
                        "Nobody has taken this report yet."
                    });
                let mut item = Need::new(
                    Priority::Waiting,
                    Glyph::Shield,
                    format!("{name} was reported"),
                    reason,
                    if report.claimed {
                        "Follow up"
                    } else {
                        "Review"
                    },
                    Some(player.map_or_else(
                        || "Look at the report".into(),
                        |name| format!("Look at the report about {name}"),
                    )),
                    Route::Support {
                        network: Some(network.to_string()),
                        case: Some(report.id.to_string()),
                    },
                );
                item.since = Some(report.opened);
                self.needs.push(item);
            }
        }
    }

    fn servers(&mut self, data: &Facts, network: NetworkId, join: Option<&JoinAddress>) {
        let Some(groups) = &data.groups else {
            return;
        };
        self.servers = Some(groups.len());
        let Some(instances) = &data.instances else {
            self.unknown = true;
            return;
        };
        let mut by_group: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for instance in instances {
            by_group
                .entry(instance.group_id)
                .or_default()
                .push(instance);
        }
        for group in groups {
            let copies = by_group
                .get(&group.id)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let serving: Vec<_> = copies.iter().filter_map(|i| i.serving()).collect();
            let game = data
                .games
                .iter()
                .flatten()
                .find(|g| g.group() == Some(group.id));
            let name = game.map_or(&group.name, |g| &g.name);
            let broken = self.health(data, network, group, name, copies, &serving);
            let lobby = group.kind == "lobby";
            if !lobby && !matches!(group.kind.as_str(), "game" | "arena") {
                continue;
            }
            let host = join.and_then(|j| j.for_group(group.id));
            // Closing a game removes its room, but can leave its server
            // running. Only a separate, allowed host can still admit players.
            if !lobby && host.is_none() && game.is_some_and(|g| !g.has_room()) {
                continue;
            }
            let waiting_room =
                host.is_some_and(|h| h.room) || join.is_none() && game.is_some_and(Game::has_room);
            // A sleeping game with a real waiting room accepts players and
            // starts on demand. A stopped lobby or failed deployment doesn't.
            let waking = serving.is_empty()
                && waiting_room
                && !broken
                && game.is_some_and(Game::starts_on_join);
            if serving.is_empty() && !waking {
                continue;
            }
            if !lobby
                && host.is_none()
                && join.is_some_and(|j| j.hosts.iter().any(|h| h.group_id == Some(group.id)))
            {
                continue;
            }
            let address = host.and_then(|h| h.address.clone()).or_else(|| {
                if lobby {
                    join.and_then(|j| j.address.clone())
                } else {
                    None
                }
            });
            let players = serving
                .iter()
                .map(|r| {
                    if lobby {
                        r.connections
                    } else {
                        r.participants.or(r.connections)
                    }
                    .map(u64::from)
                })
                .sum::<Option<u64>>();
            if lobby && players.is_some_and(|p| p > 0) {
                self.lobby_visited = true;
            }
            let waiting = data.queues.as_ref().map(|q| {
                q.tickets
                    .iter()
                    .filter(|t| t.room == Some(group.id) && !t.detached && !t.connecting)
                    .count()
            });
            let needed = waiting.and_then(|count| {
                let minimum = data.rules.as_ref()?.minimum(group.id)?;
                Some(minimum.saturating_sub(count))
            });
            let revision = serving
                .iter()
                .find_map(|r| r.map.as_ref())
                .or_else(|| game.and_then(Game::published_map));
            let picture = revision.and_then(|revision| {
                let map = data
                    .maps
                    .as_ref()?
                    .iter()
                    .find(|m| m.branches.values().any(|v| v == revision))?;
                Some((map.id.clone(), revision.clone()))
            });
            let route = game.map_or_else(
                || Route::group(Some(network), group.id),
                |g| g.route(network),
            );
            self.open.push(Place {
                lobby,
                name: name.clone(),
                href: route.to_string(),
                picture,
                address,
                local_only: host
                    .filter(|h| h.address.is_some())
                    .map_or_else(|| join.is_some_and(|j| j.local_only), |h| h.local_only),
                template: game.map_or_else(String::new, |g| g.template.clone()),
                detail: place_detail(waking, players, waiting, needed, lobby, name),
                round: if lobby { None } else { round(&serving) },
            });
        }
        self.games = Some(self.open.iter().filter(|p| !p.lobby).count());
    }

    fn health(
        &mut self,
        data: &Facts,
        network: NetworkId,
        group: &Group,
        name: &str,
        copies: &[&Instance],
        serving: &[&Runtime],
    ) -> bool {
        let link = Route::group(Some(network), group.id);
        self.running += usize::from(!serving.is_empty());
        let missing = serving.len() < group.target as usize;
        let failed = copies.iter().any(|i| {
            !i.canary
                && !i.retiring
                && i.intent == "run"
                && (i.phase == "failed" || i.runtime.as_ref().is_some_and(|r| r.phase == "failed"))
        });
        let starting = copies.iter().any(|i| {
            i.assigned()
                && matches!(
                    i.phase.as_str(),
                    "pending" | "assigned" | "preparing" | "starting"
                )
        });
        // Automatic retries replace a failed generation. Its current phase may
        // already be starting again by the time the next reading arrives.
        let retrying = copies.iter().any(|i| {
            i.restarts >= 2
                && i.assigned()
                && matches!(
                    i.phase.as_str(),
                    "pending" | "assigned" | "preparing" | "starting"
                )
        });
        let issue = if data
            .queues
            .as_ref()
            .is_some_and(|q| q.failures.contains_key(&group.id))
        {
            Some((
                "can’t start a round",
                "The last round could not start. Check the game and server settings.",
            ))
        } else if missing && data.blocked.contains(&group.id) {
            Some((
                "can’t start",
                "Check the space on your machines and the server’s requirements.",
            ))
        } else if missing && retrying {
            Some((
                "keeps restarting",
                "Atoll has already tried to restart this server more than once.",
            ))
        } else if missing && failed && !starting {
            Some((
                "failed to start",
                "Players may have to wait. Check what happened on the server.",
            ))
        } else if missing && !starting && copies.iter().any(|i| i.assigned() && i.runtime.is_none())
        {
            Some((
                "isn’t responding",
                "Atoll has no recent health reading from this server.",
            ))
        } else {
            None
        };
        if let Some((title, reason)) = issue {
            self.needs.push(Need::new(
                Priority::Broken,
                Glyph::Warning,
                format!("{name} {title}"),
                reason,
                "Check server",
                Some(format!("Check {name}")),
                link,
            ));
            return true;
        }
        self.starting |= missing;
        if let Some(rate) = serving
            .iter()
            .filter(|r| r.metrics.tick_count > 0)
            .map(|r| r.metrics.tps_milli)
            .min()
            .filter(|tps| *tps <= 19_000)
        {
            let state = crate::words::speed(f64::from(rate) / 1000.0).to_lowercase();
            self.needs.push(Need::new(
                Priority::Slow,
                Glyph::Activity,
                format!("{name} is {state}"),
                "Players may notice a delay.",
                "Check server",
                Some(format!("Check {name}")),
                link,
            ));
        }
        false
    }

    fn content(&mut self, data: &Facts, network: NetworkId) {
        for review in data.reviews.iter().flatten() {
            self.needs.push(Need::new(
                Priority::Other,
                Glyph::Files,
                format!("{} is waiting for review", review.name),
                format!("A change to {} is ready to check.", review.environment),
                "Review",
                Some(format!("Review {}", review.name)),
                Route::Kraken {
                    network: Some(network.to_string()),
                    environment: Some(review.environment.clone()),
                    screen: Some("review".into()),
                    schema: None,
                    version: None,
                    entry: None,
                    draft: Some(review.draft_id.clone()),
                },
            ));
        }
        for game in data.games.iter().flatten() {
            if game.ready_for_review() {
                self.needs.push(Need::new(
                    Priority::Other,
                    Glyph::Play,
                    format!("{} has a version that passed its tests", game.name),
                    "Players can’t enter this version yet.",
                    "Look at it",
                    Some(format!("Review the new version of {}", game.name)),
                    game.route(network),
                ));
            }
        }
    }

    fn installation(&mut self, data: &Facts, network: Option<NetworkId>, now: Timestamp) {
        // A network made today has nothing to lose yet. The missing backup
        // starts to matter with the first open game or on the second day.
        let new = network.is_some_and(|id| {
            let created = id.into_ulid().timestamp_ms();
            let now = now.into_jiff().as_millisecond().max(0) as u64;
            now.saturating_sub(created) < 86_400_000
        });
        if let Some(backup) = &data.backup
            && !(new
                && self.games.is_none_or(|open| open == 0)
                && backup.config.is_none()
                && !backup.suspended
                && backup.last_failure.is_none())
            && (backup.suspended
                || backup.config.as_ref().is_none_or(|config| !config.enabled)
                || !backup.unsatisfied.is_empty()
                || backup.last_failure.is_some())
        {
            let (priority, title, detail) = if backup.suspended {
                (
                    Priority::Broken,
                    "Backups are paused after a restore",
                    "Review backup settings to resume backups, removal of old copies and expiry of erased data.",
                )
            } else if backup.last_failure.is_some() {
                (
                    Priority::Broken,
                    "The latest backup failed",
                    "Check the backup location and available space.",
                )
            } else if backup.config.is_none() {
                (
                    Priority::Other,
                    "There is no backup of your network yet",
                    "One damaged disk and everything is gone",
                )
            } else if backup.config.as_ref().is_some_and(|config| !config.enabled) {
                (
                    Priority::Other,
                    "Backups are off",
                    "The saved schedule won’t make new copies.",
                )
            } else {
                (
                    Priority::Other,
                    "A backup needs attention",
                    backup
                        .unsatisfied
                        .first()
                        .map_or("A backup is missing.", String::as_str),
                )
            };
            // Only a first setup or a disabled one opens the dialog itself.
            let set_up = data.can_configure
                && !backup.suspended
                && backup.config.as_ref().is_none_or(|config| !config.enabled);
            let route = Route::NetworkSettings {
                network: network.map(|id| id.to_string()),
                open: set_up.then(|| "backups".into()),
            };
            self.needs.push(Need::new(
                priority,
                Glyph::Warning,
                title,
                detail,
                match &backup.config {
                    None if data.can_configure && !backup.suspended => "Set up backups",
                    Some(config) if data.can_configure && !config.enabled && !backup.suspended => {
                        "Turn backups on"
                    }
                    _ => "Review backups",
                },
                None,
                route,
            ));
        }
        for token in data.tokens.iter().flatten() {
            if token.revoked_at.is_some() || !applies(token.scope.as_ref(), network) {
                continue;
            }
            let Some(left) = token.expires_at.duration_since(now) else {
                continue;
            };
            if left > Duration::from_secs(7 * 86400) {
                continue;
            }
            let time = match left.as_secs().div_ceil(86400) {
                0 | 1 => "within a day".to_owned(),
                days => format!("in {days} days"),
            };
            self.needs.push(Need::new(
                Priority::Other,
                Glyph::Lock,
                format!("{} expires {time}", token.label),
                "Replace this token so the program that uses it can keep working.",
                "Review tokens",
                Some(format!("Review {}", token.label)),
                Route::TeamSettings {
                    network: network.map(|id| id.to_string()),
                },
            ));
        }
    }
}

fn applies(scope: Option<&Scope>, network: Option<NetworkId>) -> bool {
    scope.is_none() || scope == network.map(Scope::Network).as_ref()
}

impl Game {
    pub(super) fn route(&self, network: NetworkId) -> Route {
        let Ok(game_key) = self.key.parse() else {
            return Route::games(Some(network), None);
        };
        Route::Game {
            game_key,
            network: Some(network.to_string()),
            tab: None,
        }
    }

    fn group(&self) -> Option<GroupId> {
        self.detail.as_ref()?.live.as_ref().map(|d| d.group_id)
    }

    // A sleeping game has no runtime map. Use the tested map only if
    // the same publication is live and no new draft could have replaced it.
    fn published_map(&self) -> Option<&String> {
        let detail = self.detail.as_ref()?;
        let release = detail.release_id.as_ref()?;
        if detail.draft_id.is_some()
            || !detail.releasable
            || detail.live.as_ref()?.release_id.as_ref() != Some(release)
        {
            return None;
        }
        Some(&detail.candidate.as_ref()?.world)
    }

    fn has_room(&self) -> bool {
        self.detail
            .as_ref()
            .and_then(|d| d.live.as_ref())
            .is_some_and(|l| l.host.is_some())
    }

    fn starts_on_join(&self) -> bool {
        self.detail
            .as_ref()
            .and_then(|d| d.live.as_ref())
            .is_some_and(|l| matches!(l.state.as_str(), "waiting" | "starting"))
    }

    fn ready_for_review(&self) -> bool {
        self.tested == Some(true)
            && self.detail.as_ref().is_some_and(|detail| {
                detail.releasable
                    && (detail.draft_id.is_some()
                        || detail.live.as_ref().is_none_or(|live| {
                            detail.release_id != live.release_id
                                || matches!(live.state.as_str(), "stopped" | "failed" | "halted")
                        }))
            })
    }
}

fn place_detail(
    waking: bool,
    players: Option<u64>,
    waiting: Option<usize>,
    needed: Option<usize>,
    lobby: bool,
    name: &str,
) -> String {
    if lobby {
        return match players {
            Some(n @ 1..) => format!("{} in the lobby", format_number(n)),
            _ if !name.to_lowercase().contains("lobby") => "Lobby".into(),
            _ => String::new(),
        };
    }
    let playing = match players {
        _ if waking => "Starts when players join".to_owned(),
        Some(1) => "1 is playing".to_owned(),
        Some(n @ 2..) => format!("{} are playing", format_number(n)),
        _ => String::new(),
    };
    let Some(count @ 1..) = waiting else {
        return playing;
    };
    let mut line = format!("{} waiting", format_number(count));
    match needed {
        Some(1) => line.push_str(" for one more player"),
        Some(n @ 2..) => line.push_str(&format!(" for {} more players", format_number(n))),
        // There are enough of them. The round starts by itself.
        _ => {}
    }
    if playing.is_empty() {
        line
    } else {
        format!("{playing}, {line}")
    }
}

// Rounds belong to a copy. Do not claim a single round number when several
// are in progress. Keep the extra context with the link to the game.
fn round(serving: &[&Runtime]) -> Option<String> {
    let mut rounds = serving
        .iter()
        .filter_map(|r| r.arena.as_ref())
        .flat_map(|a| &a.matches)
        .filter(|m| m.state == "running");
    if let Some(first) = rounds.next() {
        let others = rounds.count();
        Some(if others == 0 {
            format!("Round {}", format_number(first.resets.saturating_add(1)))
        } else {
            format!("{} rounds in progress", others + 1)
        })
    } else {
        serving
            .iter()
            .any(|r| matches!(r.game_phase.as_deref(), Some("playing" | "running")))
            .then(|| "Round in progress".to_owned())
    }
}

pub(super) fn team_ready(data: &Facts, network: NetworkId) -> bool {
    data.accounts
        .iter()
        .flatten()
        .filter(|a| {
            a.state == "active"
                && a.assignments
                    .iter()
                    .any(|role| applies(role.scope.as_ref(), Some(network)))
        })
        .count()
        >= 2
}
