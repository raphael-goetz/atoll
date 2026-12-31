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
use atoll_control::{
    CLICKS_DIR, ClickOutcome, DIRECT_CLICK, LIVE_FILE, ListRequest, ListView, LiveFile, LiveValues,
    MenuClick,
};
use atoll_pumpkin::{SceneVisit, SceneVisitDecision};
use atoll_types::{InstanceId, PlayerId, Timestamp, players::SessionEpoch};
use tracing::warn;

/// Values older than this are unknown. The node asks every two seconds.
const FRESH: Duration = Duration::from_secs(15);
/// Longest time a player waits for the end of a click. Longer than the
/// control plane works on one.
const ANSWER: Duration = Duration::from_secs(45);
/// Longest time a player looks at a list without rows.
const ROWS: Duration = Duration::from_secs(10);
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
    purpose: Purpose,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    Click,
    /// The rows of a list. They arrive beside the end of the request.
    Rows,
    /// A click on a row.
    Row,
    /// A word for a part, which says itself what happened.
    Word,
    /// A click on a figure for the entries of parts that name it. Nobody
    /// asked for an answer.
    Named,
}

/// How a request of a player ended.
pub(crate) enum Reply {
    /// Rows of a list.
    Rows(ListView),
    /// The click on a row counts, so the rows can look different now.
    Taken,
    /// The sentence for a click.
    Told(&'static str),
    /// There are no rows, and why.
    NoRows(&'static str),
}

pub(crate) struct Ended {
    pub(crate) sequence: u64,
    pub(crate) player: PlayerId,
    pub(crate) arrival: Option<SessionEpoch>,
    pub(crate) reply: Reply,
}

impl Ended {
    fn new(sequence: u64, pending: &Pending, outcome: ClickOutcome) -> Option<Self> {
        let reply = match (pending.purpose, outcome) {
            (Purpose::Word, ClickOutcome::Done) | (Purpose::Named, _) => return None,
            (Purpose::Row, ClickOutcome::Done) => Reply::Taken,
            (Purpose::Rows, outcome) => Reply::NoRows(text(outcome)),
            (_, outcome) => Reply::Told(text(outcome)),
        };
        Some(Self::with(sequence, pending, reply))
    }

    fn with(sequence: u64, pending: &Pending, reply: Reply) -> Self {
        Self {
            sequence,
            player: pending.player,
            arrival: pending.arrival,
            reply,
        }
    }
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
        (entry, page, slot): (ContentId, u8, u8),
        purpose: Purpose,
    ) -> Result<()> {
        self.answered()?;
        let place = (Some(entry), page, slot);
        self.enqueue(player, arrival, release, place, purpose, None)
            .map(|_| ())
    }

    /// Ask for the rows of a list, or hand over a click on one of them.
    /// Returns the number of the request.
    pub(crate) fn list(
        &mut self,
        player: PlayerId,
        arrival: Option<SessionEpoch>,
        release: Option<atoll_types::ReleaseId>,
        menu: Option<ContentId>,
        request: ListRequest,
    ) -> Result<u64> {
        self.answered()?;
        let place = (menu, 0, DIRECT_CLICK);
        let purpose = match &request.row {
            Some(_) => Purpose::Row,
            None => Purpose::Rows,
        };
        self.enqueue(player, arrival, release, place, purpose, Some(request))
    }

    fn answered(&self) -> Result<()> {
        ensure!(
            self.current(Timestamp::now()).is_some(),
            "the control plane does not answer"
        );
        Ok(())
    }

    /// Nobody waits for these rows any more. A click on a row goes on and
    /// still ends with a sentence if it fails.
    pub(crate) fn forget(&mut self, sequence: u64) {
        if self
            .pending
            .get(&sequence)
            .is_some_and(|p| p.purpose == Purpose::Rows)
        {
            self.pending.remove(&sequence);
        }
    }

    /// A first arrival can precede the node's first live report. Hand it
    /// over immediately on the same bounded spool as a direct NPC click.
    pub(crate) fn visit(&mut self, visit: SceneVisit) -> Result<()> {
        let sequence = self.enqueue(
            visit.player,
            visit.arrival,
            Some(visit.release),
            (Some(visit.scene), 0, DIRECT_CLICK),
            Purpose::Click,
            None,
        )?;
        self.visits.insert(sequence, visit.answer);
        Ok(())
    }

    fn enqueue(
        &mut self,
        player: PlayerId,
        arrival: Option<SessionEpoch>,
        release: Option<atoll_types::ReleaseId>,
        (menu, page, slot): (Option<ContentId>, u8, u8),
        purpose: Purpose,
        list: Option<ListRequest>,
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
            list,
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
                purpose,
            },
        );
        Ok(sequence)
    }

    /// Whether a player waits for the end of a click.
    pub(crate) fn waits(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The requests that ended since the last call, with what came of them.
    pub(crate) fn answers(&mut self) -> Vec<Ended> {
        let mut ended = Vec::new();
        let (lists, answers) = match &mut self.file {
            Some(LiveFile { values, .. }) => {
                (std::mem::take(&mut values.lists), values.answers.as_slice())
            }
            None => (Vec::new(), [].as_slice()),
        };
        for list in lists {
            let sequence = list.sequence;
            if let Some(pending) = self.pending.remove(&sequence) {
                ended.push(Ended::with(sequence, &pending, Reply::Rows(list.view)));
            }
        }
        for answer in answers {
            let sequence = answer.sequence;
            let Some(pending) = self.pending.get(&sequence) else {
                continue;
            };
            if pending.purpose == Purpose::Rows && answer.outcome == ClickOutcome::Done {
                // Many players can ask at once. The rows come a little later.
                continue;
            }
            if let Some(done) = self.visits.remove(&sequence) {
                if let Some(decision) = visit_decision(answer.outcome) {
                    let _ = done.send(decision);
                }
            } else {
                ended.extend(Ended::new(sequence, pending, answer.outcome));
            }
            self.pending.remove(&sequence);
        }
        self.pending.retain(|&sequence, pending| {
            let patience = if pending.purpose == Purpose::Rows {
                ROWS
            } else {
                ANSWER
            };
            let waits = pending.since.elapsed() < patience;
            if !waits && self.visits.remove(&sequence).is_none() {
                ended.extend(Ended::new(sequence, pending, ClickOutcome::Expired));
            }
            waits
        });
        ended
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
