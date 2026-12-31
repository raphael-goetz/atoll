//! Places for the guests of the installed parts. A call can keep a processor
//! busy, and the first one has to compile its component, so only a few run at
//! once. Deliveries have places of their own: a crowd of clicks and reads
//! cannot take a confirmed round from its players.
use std::{
    collections::BTreeMap,
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use atoll_control::settlement::Caller;
use atoll_store::{Error, Result};
use atoll_types::{ApiError, ErrorCode};

/// A player or a staff member waits for the answer.
const PATIENCE: Duration = Duration::from_secs(2);
/// Nobody waits for a delivery. Give up before its alarm does.
const DEADLINE: Duration = Duration::from_secs(20);
const BUSY: &str = "This part is busy. Try again in a moment";

/// No place became free in time. This says nothing about the part itself.
pub(super) fn busy(error: &Error) -> bool {
    matches!(error, Error::Rejected(e) if e.code == ErrorCode::RateLimited && e.message == BUSY)
}

pub(super) fn crowded() -> Error {
    ApiError::new(ErrorCode::RateLimited, BUSY).into()
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Line {
    /// Clicks, operations and the reads of Studio.
    Call,
    /// Lists that players open. Many do so at once, for example with a
    /// command, and nobody's click has to wait for them.
    List,
    /// Confirmed rounds, releases, public events and alarms.
    Delivery,
}

impl Line {
    const fn per_part(self) -> usize {
        match self {
            Self::Call | Self::List => 2,
            Self::Delivery => 1,
        }
    }

    const fn total(self) -> usize {
        match self {
            Self::Call => 8,
            Self::List | Self::Delivery => 4,
        }
    }
}

/// One wait for everything that a click, an operation or a delivery needs,
/// including the places of the parts that its recipe calls.
#[derive(Clone, Copy, Debug)]
pub(super) struct Turn {
    line: Line,
    until: Instant,
}

impl Turn {
    /// For the rows of a list. As many as this line lets in are read at once.
    pub(super) fn list() -> Self {
        Self {
            line: Line::List,
            until: Instant::now() + PATIENCE,
        }
    }

    pub(super) fn of(caller: &Caller) -> Self {
        let (line, wait) = match caller {
            Caller::Player(_) | Caller::Staff(_) => (Line::Call, PATIENCE),
            Caller::Part(_) | Caller::Clock => (Line::Delivery, DEADLINE),
        };
        Self {
            line,
            until: Instant::now() + wait,
        }
    }
}

struct Place {
    line: Line,
    part: String,
    /// A step in another part. Its recipe holds a place of the total already
    /// and does nothing else meanwhile. Counting it twice could leave every
    /// recipe waiting for the others. In that part the step has a place of
    /// its own, because a recipe there can be waiting for this one's part.
    nested: bool,
}

impl Place {
    fn key(&self) -> (Line, bool, String) {
        (self.line, self.nested, self.part.clone())
    }
}

#[derive(Default)]
struct Places {
    parts: BTreeMap<(Line, bool, String), usize>,
    recipes: BTreeMap<Line, usize>,
    tickets: u64,
    waiting: BTreeMap<u64, Place>,
}

impl Places {
    fn free(&self, place: &Place) -> bool {
        let line = place.line;
        let taken = |n: Option<&usize>| n.copied().unwrap_or_default();
        taken(self.parts.get(&place.key())) < line.per_part()
            && (place.nested || taken(self.recipes.get(&line)) < line.total())
    }

    // First come, first served among those who could enter. A long round
    // asks for its place again for every player and must let an alarm pass.
    fn turn(&self, ticket: u64) -> bool {
        let first = self
            .waiting
            .iter()
            .find(|(id, place)| **id == ticket || self.free(place));
        first.is_some_and(|(id, place)| *id == ticket && self.free(place))
    }
}

#[derive(Default)]
pub(super) struct Gate {
    places: Mutex<Places>,
    left: Condvar,
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, Places> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place for one recipe or operation of this part.
    pub(super) fn enter(&self, part: &str, turn: Turn) -> Result<Permit<'_>> {
        self.wait(part, turn, false)
    }

    /// A place for one step in a part that others share. Whoever has one
    /// waits for nothing else, so this wait always ends.
    pub(super) fn step(&self, part: &str, turn: Turn) -> Result<Permit<'_>> {
        self.wait(part, turn, true)
    }

    fn wait(&self, part: &str, turn: Turn, nested: bool) -> Result<Permit<'_>> {
        let line = turn.line;
        let mut places = self.lock();
        let ticket = places.tickets;
        places.tickets += 1;
        places.waiting.insert(
            ticket,
            Place {
                line,
                part: part.to_owned(),
                nested,
            },
        );
        let patience = turn.until.saturating_duration_since(Instant::now());
        let (mut places, wait) = self
            .left
            .wait_timeout_while(places, patience, |places| !places.turn(ticket))
            .unwrap_or_else(PoisonError::into_inner);
        let place = places.waiting.remove(&ticket);
        let entered = place.filter(|_| !wait.timed_out());
        if let Some(place) = &entered {
            *places.parts.entry(place.key()).or_default() += 1;
            if !nested {
                *places.recipes.entry(line).or_default() += 1;
            }
        }
        drop(places);
        // Someone behind this ticket may be next now.
        self.left.notify_all();
        let place = entered.ok_or_else(crowded)?;
        Ok(Permit { gate: self, place })
    }
}

pub(super) struct Permit<'a> {
    gate: &'a Gate,
    place: Place,
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let key = self.place.key();
        let mut places = self.gate.lock();
        if let Some(n) = places.parts.get_mut(&key) {
            *n -= 1;
            if *n == 0 {
                places.parts.remove(&key);
            }
        }
        if !self.place.nested
            && let Some(n) = places.recipes.get_mut(&self.place.line)
        {
            *n -= 1;
        }
        drop(places);
        self.gate.left.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, thread};

    use super::*;

    fn turn(line: Line, wait: Duration) -> Turn {
        Turn {
            line,
            until: Instant::now() + wait,
        }
    }

    const LONG: Duration = Duration::from_secs(30);

    #[test]
    fn a_crowd_of_clicks_waits_and_never_takes_the_place_of_a_round() -> Result<()> {
        let gate = Gate::default();
        let click = || turn(Line::Call, LONG);
        let mut crowd = Vec::new();
        for part in ["one", "two", "three", "four"] {
            crowd.push(gate.enter(part, click())?);
            crowd.push(gate.enter(part, click())?);
        }
        let round = gate.enter("one", turn(Line::Delivery, Duration::ZERO))?;
        for part in ["one", "five"] {
            let refused = gate.enter(part, turn(Line::Call, Duration::from_millis(20)));
            assert!(refused.is_err_and(|error| busy(&error)));
        }
        thread::scope(|scope| {
            let late = scope.spawn(|| gate.enter("one", click()).map(drop));
            while gate.lock().waiting.is_empty() {
                thread::yield_now();
            }
            drop(crowd.swap_remove(0));
            late.join().unwrap()
        })?;
        drop((crowd, round));
        assert!(gate.lock().parts.is_empty());
        assert!(gate.lock().recipes.values().all(|n| *n == 0));
        Ok(())
    }

    #[test]
    fn a_crowd_with_lists_never_takes_the_place_of_a_click() -> Result<()> {
        let gate = Gate::default();
        let now = |line| turn(line, Duration::ZERO);
        let lists = [
            gate.enter("quests", now(Line::List))?,
            gate.enter("quests", now(Line::List))?,
        ];
        let refused = gate.enter("quests", now(Line::List));
        assert!(refused.is_err_and(|error| busy(&error)));
        drop(gate.enter("quests", now(Line::Call))?);
        drop(lists);
        Ok(())
    }

    #[test]
    fn a_long_round_lets_a_waiting_alarm_pass_between_two_players() -> Result<()> {
        let gate = Gate::default();
        let (send, order) = mpsc::channel();
        let first = gate.enter("quests", turn(Line::Delivery, LONG))?;
        thread::scope(|scope| {
            for (name, waiting) in [("alarm", 1), ("next player", 2)] {
                let (send, gate) = (send.clone(), &gate);
                scope.spawn(move || {
                    let place = gate.enter("quests", turn(Line::Delivery, LONG));
                    send.send(name).unwrap();
                    drop(place);
                });
                while gate.lock().waiting.len() < waiting {
                    thread::yield_now();
                }
            }
            drop(first);
        });
        assert_eq!(
            order.try_iter().collect::<Vec<_>>(),
            ["alarm", "next player"]
        );
        Ok(())
    }

    #[test]
    fn full_recipes_can_still_run_their_steps_in_a_shared_part() -> Result<()> {
        let gate = Gate::default();
        let wait = || turn(Line::Delivery, LONG);
        let recipes = ["one", "two", "three", "four"].map(|part| gate.enter(part, wait()));
        let recipes = recipes.into_iter().collect::<Result<Vec<_>>>()?;
        drop(gate.step("words", wait())?);
        drop(recipes);
        Ok(())
    }

    // The owner of a network can put a recipe of either part into the other.
    #[test]
    fn two_parts_that_use_each_other_never_wait_for_each_other() -> Result<()> {
        let gate = Gate::default();
        let now = || turn(Line::Delivery, Duration::ZERO);
        let recipes = [gate.enter("one", now())?, gate.enter("two", now())?];
        let steps = [gate.step("two", now())?, gate.step("one", now())?];
        // A part that many share still runs only so many steps at a time.
        assert!(gate.step("one", now()).is_err_and(|error| busy(&error)));
        drop(steps);
        drop(gate.step("one", now())?);
        drop(recipes);
        assert!(gate.lock().parts.is_empty());
        Ok(())
    }
}
