//! The link between this server's menus and the control plane: a directory of
//! click files that the node hands over, and the file it writes back with the
//! values of the network and the ends of the clicks.

use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use atoll_content::ContentId;
use atoll_control::{CLICKS_DIR, ClickOutcome, LIVE_FILE, LiveFile, LiveValues, MenuClick};
use atoll_pumpkin::{SceneVisit, SceneVisitDecision};
use atoll_types::{InstanceId, PlayerId, Timestamp, players::SessionEpoch};
use tracing::warn;

/// Values older than this are unknown. The node asks every two seconds.
const FRESH: Duration = Duration::from_secs(15);
/// Longest time a player waits for the end of a click. Longer than the
/// control plane works on one.
const ANSWER: Duration = Duration::from_secs(45);
/// Clicks one player may have under way.
const PER_PLAYER: usize = 4;
/// Clicks a server may have under way.
const PER_SERVER: usize = 512;

/// The node's side of the menu runtime. Without a node nothing is known and
/// every click that needs the control plane is refused.
#[derive(Default)]
pub(crate) struct Network {
    link: Option<Link>,
    file: Option<LiveFile>,
    visits: BTreeMap<u64, tokio::sync::oneshot::Sender<SceneVisitDecision>>,
    pending: BTreeMap<u64, Pending>,
}

struct Pending {
    player: PlayerId,
    arrival: Option<SessionEpoch>,
    since: Instant,
}

struct Link {
    data: PathBuf,
    instance: InstanceId,
    generation: u64,
    next: u64,
}

impl Network {
    /// Start for this process lifetime. Clicks an earlier process left behind
    /// are dropped: nobody waits for them any more.
    pub(crate) fn open(data: &Path, (instance, generation): (InstanceId, u64)) -> Result<Self> {
        let clicks = data.join(CLICKS_DIR);
        for old in [&clicks, &data.join(LIVE_FILE)] {
            let removed = if old.is_dir() {
                fs::remove_dir_all(old)
            } else {
                fs::remove_file(old)
            };
            match removed {
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    return Err(error).context("removing old menu clicks");
                }
                _ => {}
            }
        }
        fs::create_dir(&clicks).context("creating the menu click directory")?;
        // The number must not repeat if this lifetime ever starts twice.
        let start = Timestamp::now().into_jiff().as_microsecond();
        Ok(Self {
            link: Some(Link {
                data: data.to_owned(),
                instance,
                generation,
                next: u64::try_from(start).unwrap_or_default(),
            }),
            ..Self::default()
        })
    }

    /// Read the node's file again. A file that is missing, damaged or meant
    /// for another lifetime leaves the last values to grow old.
    pub(crate) fn read(&mut self) {
        let Some(link) = &self.link else { return };
        let bytes = match fs::read(link.data.join(LIVE_FILE)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return,
            Err(error) => {
                warn!(%error, "network values not read");
                return;
            }
        };
        match serde_json::from_slice::<LiveFile>(&bytes) {
            Ok(file)
                if file.values.instance_id == link.instance
                    && file.values.generation == link.generation =>
            {
                self.file = Some(file);
            }
            Ok(_) => {}
            Err(error) => warn!(%error, "network values not read"),
        }
    }

    /// The network's values if they are recent enough to show.
    pub(crate) fn current(&self, now: Timestamp) -> Option<&LiveValues> {
        self.file
            .as_ref()
            // A file from the future comes from a clock that was set back.
            .filter(|file| now.duration_since(file.at).is_none_or(|age| age < FRESH))
            .map(|file| &file.values)
    }

    /// Hand a click on a slot of the active release to the node.
    pub(crate) fn click(
        &mut self,
        player: PlayerId,
        arrival: Option<SessionEpoch>,
        release: Option<atoll_types::ReleaseId>,
        place: (ContentId, u8, u8),
    ) -> Result<()> {
        ensure!(
            self.current(Timestamp::now()).is_some(),
            "the control plane does not answer"
        );
        self.enqueue(player, arrival, release, place).map(|_| ())
    }

    /// A first arrival can precede the node's first live report. Hand it
    /// over immediately on the same bounded spool as a direct NPC click.
    pub(crate) fn visit(&mut self, visit: SceneVisit) -> Result<()> {
        let sequence = self.enqueue(
            visit.player,
            visit.arrival,
            Some(visit.release),
            (visit.scene, 0, atoll_control::DIRECT_CLICK),
        )?;
        self.visits.insert(sequence, visit.answer);
        Ok(())
    }

    fn enqueue(
        &mut self,
        player: PlayerId,
        arrival: Option<SessionEpoch>,
        release: Option<atoll_types::ReleaseId>,
        (menu, page, slot): (ContentId, u8, u8),
    ) -> Result<u64> {
        let Some(link) = &mut self.link else {
            bail!("no node runs this server");
        };
        let own = self.pending.values().filter(|p| p.player == player).count();
        ensure!(
            own < PER_PLAYER && self.pending.len() < PER_SERVER,
            "too many clicks under way"
        );
        let sequence = link.next;
        link.next += 1;
        let click = MenuClick {
            arrival,
            release,
            instance_id: link.instance,
            generation: link.generation,
            sequence,
            player,
            menu,
            page,
            slot,
            at: Timestamp::now(),
        };
        // The node looks for `.json` only, so it never reads half a file.
        let directory = link.data.join(CLICKS_DIR);
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        file.write_all(&serde_json::to_vec(&click)?)?;
        file.persist(directory.join(format!("{sequence:020}.json")))?;
        self.pending.insert(
            sequence,
            Pending {
                player,
                arrival,
                since: Instant::now(),
            },
        );
        Ok(sequence)
    }

    /// Whether a player waits for the end of a click.
    pub(crate) fn waits(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The clicks that ended since the last call, with the text to show.
    pub(crate) fn answers(&mut self) -> Vec<(PlayerId, Option<SessionEpoch>, &'static str)> {
        let mut texts = Vec::new();
        let ended = self.file.iter().flat_map(|file| &file.values.answers);
        for answer in ended {
            if let Some(pending) = self.pending.remove(&answer.sequence) {
                if let Some(done) = self.visits.remove(&answer.sequence) {
                    if let Some(decision) = visit_decision(answer.outcome) {
                        let _ = done.send(decision);
                    }
                } else {
                    texts.push((pending.player, pending.arrival, text(answer.outcome)));
                }
            }
        }
        self.pending.retain(|sequence, pending| {
            let waits = pending.since.elapsed() < ANSWER;
            if !waits && self.visits.remove(sequence).is_none() {
                texts.push((
                    pending.player,
                    pending.arrival,
                    "That did not work. Please try again later.",
                ));
            }
            waits
        });
        texts
    }
}

fn visit_decision(outcome: ClickOutcome) -> Option<SceneVisitDecision> {
    match outcome {
        ClickOutcome::Done => Some(SceneVisitDecision::First),
        ClickOutcome::AlreadyThere => Some(SceneVisitDecision::Seen),
        _ => None,
    }
}

#[test]
fn only_a_recorded_visit_counts_as_seen() {
    assert_eq!(
        visit_decision(ClickOutcome::Done),
        Some(SceneVisitDecision::First)
    );
    assert_eq!(
        visit_decision(ClickOutcome::AlreadyThere),
        Some(SceneVisitDecision::Seen)
    );
    for outcome in [
        ClickOutcome::Expired,
        ClickOutcome::Full,
        ClickOutcome::Failed,
    ] {
        assert_eq!(visit_decision(outcome), None);
    }
}

fn text(outcome: ClickOutcome) -> &'static str {
    match outcome {
        ClickOutcome::Done => "Done.",
        ClickOutcome::AlreadyThere => "You are already there.",
        ClickOutcome::Full => "There is no free place right now. Please try again later.",
        ClickOutcome::Unavailable => "This destination is not available right now.",
        ClickOutcome::Queued => "You joined the game queue. Use /cancel to leave.",
        ClickOutcome::TooSoon => "Please wait a moment before you do that again.",
        ClickOutcome::Busy => {
            "Too many players are doing this right now. Please try again in a minute."
        }
        ClickOutcome::NotApproved => "This action is not enabled on this network.",
        ClickOutcome::Failed | ClickOutcome::Expired => {
            "That did not work. Please try again later."
        }
    }
}
