//! Support conversations: the transition table, claims in a race, numbered
//! messages with keys, delivery across a restart, notes, limits, totals and
//! privacy, under a fixed clock.
#![cfg(test)]

use std::time::Duration;

use atoll_moderation::support::{
    self, Action, Actor, BURST, Delivery, Durations, Filter, KEEP, PlayerState, REOPEN, SPACING,
    Sent, Start, State, Step, Ticket, Via, privacy,
};
use atoll_store::{Storage, Store};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, OperationId, PlayerId, TicketId, Timestamp,
    players::PlayerRef,
};

struct Net {
    store: Store,
    network: NetworkId,
    player: PlayerRef,
    start: Timestamp,
    dir: tempfile::TempDir,
}

fn key() -> OperationId {
    OperationId::generate()
}

fn staff() -> Actor {
    Actor {
        account: AccountId::generate(),
        assigns: false,
    }
}

fn lead() -> Actor {
    Actor {
        assigns: true,
        ..staff()
    }
}

impl Net {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            store: Store::open(dir.path()).unwrap(),
            network: NetworkId::generate(),
            player: PlayerRef::generate(),
            start: Timestamp::now(),
            dir,
        }
    }

    fn at(&self, seconds: u64) -> Timestamp {
        self.start
            .checked_add(Duration::from_secs(seconds))
            .unwrap()
    }

    fn cutoffs(&self, seconds: u64) -> privacy::Cutoffs {
        let before = self.start.checked_sub(Duration::from_secs(1)).unwrap();
        privacy::Cutoffs {
            conversations: self.at(seconds).checked_sub(KEEP).unwrap(),
            messages: before,
            notes: before,
        }
    }

    fn send(&self, id: OperationId, body: &str, seconds: u64) -> Result<Sent, ApiError> {
        Ok(self.store.write(|tx| {
            Ok(support::send(
                tx,
                self.network,
                self.player,
                id,
                body,
                Via::Game,
                self.at(seconds),
            )?)
        })?)
    }

    fn step(&self, id: TicketId, by: Actor, step: Step, seconds: u64) -> Result<Ticket, ApiError> {
        let revision = self.ticket(id).revision;
        self.step_at(id, revision, by, step, seconds)
    }

    fn step_at(
        &self,
        id: TicketId,
        revision: u64,
        by: Actor,
        step: Step,
        seconds: u64,
    ) -> Result<Ticket, ApiError> {
        Ok(self.store.write(|tx| {
            Ok(support::change(
                tx,
                self.network,
                id,
                revision,
                by,
                step,
                self.at(seconds),
            )?)
        })?)
    }

    fn reply(
        &self,
        id: TicketId,
        by: Actor,
        key: OperationId,
        body: &str,
        seconds: u64,
    ) -> Result<Sent, ApiError> {
        Ok(self.store.write(|tx| {
            Ok(support::reply(
                tx,
                self.network,
                id,
                by.account,
                key,
                body,
                self.at(seconds),
            )?)
        })?)
    }

    fn note(&self, id: TicketId, by: Actor, body: &str) {
        self.store
            .write(|tx| {
                Ok(support::note(
                    tx,
                    self.network,
                    id,
                    by.account,
                    key(),
                    body,
                    self.at(0),
                )?)
            })
            .unwrap();
    }

    fn thread(&self, id: TicketId) -> support::Thread {
        self.store
            .read(|tx| Ok(support::thread(tx, self.network, id, staff(), None, 100)?))
            .unwrap()
    }

    fn ticket(&self, id: TicketId) -> Ticket {
        self.thread(id).ticket
    }

    fn bodies(&self, id: TicketId) -> Vec<String> {
        let messages = self.thread(id).messages;
        for (index, message) in messages.iter().enumerate() {
            assert_eq!(message.seq, index as u64 + 1);
        }
        messages.into_iter().map(|m| m.body).collect()
    }

    fn queued(&self, id: TicketId) -> Vec<(u64, String)> {
        self.store
            .read(|tx| Ok(support::queued(tx, self.network, id, 10)?))
            .unwrap()
            .into_iter()
            .map(|m| (m.seq, m.body))
            .collect()
    }

    fn acknowledge(&self, id: TicketId, seq: u64, read: bool) {
        self.store
            .write(|tx| {
                Ok(support::acknowledge(
                    tx,
                    self.network,
                    self.player,
                    id,
                    seq,
                    read,
                )?)
            })
            .unwrap();
    }

    fn totals(&self, seconds: u64) -> (support::Counters, u64) {
        self.store
            .read(|tx| Ok(support::totals(tx, self.network, self.at(seconds))?))
            .unwrap()
    }

    fn subject(&self, account: Option<AccountId>) -> privacy::Subject {
        privacy::Subject {
            network: self.network,
            player: PlayerId(Default::default()),
            reference: self.player,
            account,
        }
    }
}

fn code<T: std::fmt::Debug>(result: Result<T, ApiError>) -> ErrorCode {
    result.unwrap_err().code
}

#[test]
fn every_transition_is_in_the_table_and_an_illegal_one_changes_nothing() {
    let net = Net::new();
    let owner = lead();
    let steps = [
        Step::Claim,
        Step::Assign(AccountId::generate()),
        Step::Release,
        Step::WaitPlayer,
        Step::WaitStaff,
        Step::Escalate,
        Step::Resolve,
        Step::Close,
        Step::Reopen,
    ];
    // The steps that lead a new conversation into each state.
    let paths: [(State, &[Step]); 7] = [
        (State::Unassigned, &[]),
        (State::Assigned, &[Step::Claim]),
        (State::WaitingPlayer, &[Step::Claim, Step::WaitPlayer]),
        (State::WaitingStaff, &[Step::Claim, Step::WaitStaff]),
        (State::Escalated, &[Step::Escalate]),
        (State::Resolved, &[Step::Claim, Step::Resolve]),
        (State::Closed, &[Step::Close]),
    ];
    let (mut legal, mut illegal) = (0, 0);
    for (state, path) in paths {
        for step in steps {
            let net = Net {
                player: PlayerRef::generate(),
                store: net.store.clone(),
                dir: tempfile::tempdir().unwrap(),
                ..net
            };
            let id = net.send(key(), "Help", 0).unwrap().ticket;
            for step in path {
                net.step(id, owner, *step, 1).unwrap();
            }
            let before = net.ticket(id);
            assert_eq!(before.state, state);
            let result = net.step(id, owner, step, 2);
            match step.action().next(state) {
                Some(next) => {
                    let after = result.unwrap();
                    assert_eq!(after.state, next);
                    assert_eq!(after.revision, before.revision + 1);
                    assert_eq!(after.history.len(), before.history.len() + 1);
                    legal += 1;
                }
                None => {
                    assert_eq!(code(result), ErrorCode::Conflict);
                    let after = net.ticket(id);
                    assert_eq!(after.history, before.history);
                    assert_eq!((after.state, after.revision), (state, before.revision));
                    illegal += 1;
                }
            }
        }
    }
    assert!(legal > 20 && illegal > 20, "{legal} legal, {illegal} not");
    // The player can write in every state.
    for state in paths.map(|(state, _)| state) {
        assert!(Action::Message.next(state).is_some());
    }
}

#[test]
fn another_waiting_message_invalidates_resolution() {
    let net = Net::new();
    let owner = staff();
    let id = net.send(key(), "Question", 0).unwrap().ticket;
    net.step(id, owner, Step::Claim, 1).unwrap();
    net.send(key(), "Detail", 3).unwrap();
    let before = net.ticket(id);
    let rev = before.revision;
    let update = key();
    net.send(update, "Update", 6).unwrap();
    net.send(update, "Update", 6).unwrap();
    let after = net.ticket(id);
    assert_eq!(after.revision, rev + 1);
    assert_eq!(after.history, before.history);
    assert_eq!(
        code(net.step_at(id, rev, owner, Step::Resolve, 7)),
        ErrorCode::Conflict
    );
    assert_eq!(net.ticket(id).state, State::WaitingStaff);
}

#[test]
fn one_of_two_claims_wins_and_the_other_learns_who() {
    let net = Net::new();
    let id = net.send(key(), "Help", 0).unwrap().ticket;
    let revision = net.ticket(id).revision;
    let both = [staff(), staff()];
    let results = std::thread::scope(|scope| {
        both.map(|by| {
            let net = &net;
            scope.spawn(move || net.step_at(id, revision, by, Step::Claim, 1))
        })
        .map(|thread| thread.join().unwrap())
    });
    let won = results.iter().position(Result::is_ok).unwrap();
    let error = results[1 - won].as_ref().unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains(&both[won].account.to_string()));
    let ticket = net.ticket(id);
    assert_eq!(ticket.assignee, Some(both[won].account));
    assert_eq!(ticket.history.len(), 1);
}

#[test]
fn only_the_owner_or_a_lead_acts() {
    let net = Net::new();
    let (owner, other, lead) = (staff(), staff(), lead());
    let id = net.send(key(), "Help", 0).unwrap().ticket;
    assert_eq!(
        code(net.reply(id, owner, key(), "Hi", 1)),
        ErrorCode::Conflict,
        "unassigned"
    );
    net.step(id, owner, Step::Claim, 1).unwrap();
    assert_eq!(
        code(net.reply(id, other, key(), "Hi", 1)),
        ErrorCode::Forbidden
    );
    assert_eq!(
        code(net.reply(id, lead, key(), "Hi", 1)),
        ErrorCode::Forbidden,
        "a lead takes it over first"
    );
    assert_eq!(
        code(net.step(id, other, Step::Close, 1)),
        ErrorCode::Forbidden
    );
    assert_eq!(
        code(net.step(id, other, Step::Escalate, 1)),
        ErrorCode::Forbidden
    );
    net.step(id, lead, Step::Assign(other.account), 1).unwrap();
    net.reply(id, other, key(), "Hi", 1).unwrap();
    net.step(id, lead, Step::Escalate, 2).unwrap();
    assert_eq!(
        code(net.step(id, other, Step::Claim, 3)),
        ErrorCode::Forbidden
    );
    net.step(id, lead, Step::Claim, 3).unwrap();
    // A refused colleague learns who owns it and what helps.
    let refused = net.reply(id, other, key(), "Hi", 3).unwrap_err().message;
    assert!(refused.contains(&lead.account.to_string()), "{refused}");
    assert!(refused.contains("support.assign") && !refused.contains("Claim"));
    // An owner who cannot solve it escalates without help.
    net.step(id, lead, Step::Assign(owner.account), 4).unwrap();
    let escalated = net.step(id, owner, Step::Escalate, 5).unwrap();
    assert_eq!(
        (escalated.state, escalated.assignee),
        (State::Escalated, None)
    );
}

#[test]
fn queued_stops_reading_when_the_reply_page_is_full() {
    use atoll_store::{Table, WriteTransaction};

    let net = Net::new();
    let owner = staff();
    let id = net.send(key(), "Help", 0).unwrap().ticket;
    net.step(id, owner, Step::Claim, 1).unwrap();
    let first = net.reply(id, owner, key(), "First", 2).unwrap();
    let later = net.reply(id, owner, key(), "Later", 3).unwrap();
    net.store
        .write(|tx| {
            // A missing later row must only affect a page that reaches it.
            let rows: Table<((NetworkId, TicketId), u64), ()> = Table::new("support.messages", 1);
            assert!(tx.delete(rows, &((net.network, id), later.seq), None)?);
            let page = support::queued(tx, net.network, id, 1)?;
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].seq, first.seq);
            assert_eq!(
                support::queued(tx, net.network, id, 2).unwrap_err().code,
                ErrorCode::Internal
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn a_long_absence_is_read_in_pages_and_only_what_was_shown_counts() {
    let net = Net::new();
    let owner = staff();
    let id = net.send(key(), "Help", 0).unwrap().ticket;
    net.step(id, owner, Step::Claim, 1).unwrap();
    // Three bytes each, the longest a reply can be.
    let long = "€".repeat(support::MAX_REPLY);
    for n in 0..200 {
        net.reply(id, owner, key(), &long, 2 + n).unwrap();
    }
    let page = |limit| {
        net.store
            .read(|tx| {
                Ok(support::mine(
                    tx,
                    net.network,
                    net.player,
                    limit,
                    net.at(0),
                )?)
            })
            .unwrap()
            .unwrap()
    };
    let (mut next, mut pages) = (2, 0);
    while next <= 201 {
        let shown = page(5);
        let size: usize = shown.messages.iter().map(|m| m.body.len()).sum();
        assert!(size <= 24_000, "{size}");
        let first = shown.messages[0].seq;
        let last = shown.messages.last().unwrap().seq;
        // Only the last page may repeat replies: it is always the newest five.
        assert!(first == next || (first < next && last == 201), "{first}");
        let seqs: Vec<_> = shown.messages.iter().map(|m| m.seq).collect();
        assert_eq!(seqs, (first..=last).collect::<Vec<_>>(), "no gap");
        assert!(last >= next);
        assert_eq!(shown.more, last < 201);
        net.acknowledge(id, last, true);
        assert_eq!(net.ticket(id).player_read, last);
        next = last + 1;
        pages += 1;
        if shown.more {
            assert_eq!(net.queued(id)[0].0, next);
        }
    }
    assert!(pages > 20, "{pages}");
    assert!(net.queued(id).is_empty());
    // With nothing left to read it is the newest ones.
    let shown = page(5);
    assert_eq!(shown.messages.last().unwrap().seq, 201);
    assert_eq!((shown.messages.len(), shown.more), (5, false));
}

#[test]
fn a_player_without_an_answer_stops_after_thirty_messages() {
    let net = Net::new();
    let owner = staff();
    let first = key();
    let id = net.send(first, "0", 0).unwrap().ticket;
    for n in 1..30 {
        net.send(key(), "x", n * 60).unwrap();
    }
    let must_wait = |seconds| {
        net.store
            .read(|tx| {
                let now = net.at(seconds);
                Ok(support::mine(tx, net.network, net.player, 1, now)?)
            })
            .unwrap()
            .unwrap()
            .must_wait
    };
    let refused = net.send(key(), "x", 3_000).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.ends_with("when staff answer"));
    assert!(must_wait(3_000));
    assert_eq!(net.ticket(id).last, 30);
    // Ending the conversation does not reset it, a repeated key still works.
    net.step(id, owner, Step::Close, 3_001).unwrap();
    let refused = net.send(key(), "x", 3_010).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("open the conversation and answer"));
    // What the player reads changes with what `send` accepts.
    assert!(must_wait(3_000 + REOPEN.as_secs()));
    assert!(!must_wait(3_001 + REOPEN.as_secs()));
    assert_eq!(net.send(first, "0", 3_020).unwrap().seq, 1);
    net.step(id, owner, Step::Reopen, 3_030).unwrap();
    net.step(id, owner, Step::Claim, 3_031).unwrap();
    assert!(must_wait(3_031));
    net.reply(id, owner, key(), "Hi", 3_032).unwrap();
    assert!(!must_wait(3_032));
    net.send(key(), "x", 3_040).unwrap();
}

#[test]
fn a_reply_nobody_confirmed_seeing_is_unread() {
    let net = Net::new();
    let owner = staff();
    let unread = || {
        net.store
            .read(|tx| Ok(support::unread(tx, net.network, net.player)?))
            .unwrap()
    };
    assert!(!unread());
    let id = net.send(key(), "Help", 0).unwrap().ticket;
    net.step(id, owner, Step::Claim, 1).unwrap();
    net.reply(id, owner, key(), "Hi", 2).unwrap();
    assert!(!unread(), "still queued, so it will be shown");
    net.acknowledge(id, 2, false);
    assert!(unread());
    net.acknowledge(id, 2, true);
    assert!(!unread());
    net.reply(id, owner, key(), "More", 3).unwrap();
    net.acknowledge(id, 3, false);
    net.send(key(), "Thanks", 10).unwrap();
    assert!(!unread(), "an answer shows that it was seen");
}

#[test]
fn a_repeated_key_writes_nothing() {
    let net = Net::new();
    let owner = staff();
    let (first, answer) = (key(), key());
    let sent = net.send(first, "Help", 0).unwrap();
    assert_eq!((sent.seq, sent.start), (1, Start::Opened));
    // Also inside the spacing: the player's client only lost the answer.
    let again = net.send(first, "Help", 1).unwrap();
    assert_eq!((again.ticket, again.seq), (sent.ticket, 1));
    net.step(sent.ticket, owner, Step::Claim, 1).unwrap();
    let reply = net.reply(sent.ticket, owner, answer, "Hi", 2).unwrap();
    // The first result comes back even after the conversation closed.
    net.step(sent.ticket, owner, Step::Close, 3).unwrap();
    assert_eq!(net.reply(sent.ticket, owner, answer, "Hi", 4), Ok(reply));
    assert_eq!(net.bodies(sent.ticket), ["Help", "Hi"]);
}

#[test]
fn a_reply_does_not_acknowledge_an_unseen_followup() {
    let net = Net::new();
    let owner = staff();
    let first = net.send(key(), "Help", 0).unwrap();
    let id = first.ticket;
    net.step(id, owner, Step::Claim, 1).unwrap();
    net.store
        .write(|tx| Ok(support::fetched(tx, net.network, id, first.seq)?))
        .unwrap();
    let followup = net.send(key(), "More", 4).unwrap();
    net.reply(id, owner, key(), "Answer", 5).unwrap();
    let thread = net.thread(id);
    assert_eq!(thread.ticket.staff_delivered, first.seq);
    assert_eq!(thread.messages[0].delivery, Delivery::Delivered);
    assert_eq!(thread.messages[1].delivery, Delivery::Queued);
    net.store
        .write(|tx| Ok(support::fetched(tx, net.network, id, followup.seq)?))
        .unwrap();
    assert_eq!(net.thread(id).messages[1].delivery, Delivery::Delivered);
}

#[test]
fn delivery_survives_a_restart_on_either_side_of_the_acknowledgement() {
    let mut net = Net::new();
    let owner = staff();
    let id = net.send(key(), "Help", 0).unwrap().ticket;
    net.step(id, owner, Step::Claim, 1).unwrap();
    net.store
        .write(|tx| Ok(support::fetched(tx, net.network, id, 1)?))
        .unwrap();
    for (seconds, body) in [(2, "one"), (3, "two")] {
        net.reply(id, owner, key(), body, seconds).unwrap();
    }
    let reopen = |net: Net| {
        let Net {
            store,
            network,
            player,
            start,
            dir,
        } = net;
        drop(store);
        Net {
            store: Store::open(dir.path()).unwrap(),
            network,
            player,
            start,
            dir,
        }
    };
    let pending = |net: &Net| {
        net.store
            .read(|tx| Ok(support::pending(tx, net.network)?))
            .unwrap()
    };
    // Shown, but the process died before the acknowledgement: shown again.
    assert_eq!(net.queued(id), [(2, "one".into()), (3, "two".into())]);
    net = reopen(net);
    assert_eq!(net.queued(id), [(2, "one".into()), (3, "two".into())]);
    net.acknowledge(id, 2, false);
    net = reopen(net);
    assert_eq!(net.queued(id), [(3, "two".into())]);
    assert_eq!(pending(&net), [(net.player, id)]);
    net.acknowledge(id, 3, false);
    // A late duplicate of the first acknowledgement takes nothing back.
    net.acknowledge(id, 2, false);
    net = reopen(net);
    assert!(net.queued(id).is_empty() && pending(&net).is_empty());
    assert_eq!(net.bodies(id), ["Help", "one", "two"]);
    let states = |net: &Net| net.thread(id).messages.into_iter().map(|m| m.delivery);
    use Delivery::{Delivered, Queued, Read};
    assert!(states(&net).eq([Delivered, Delivered, Delivered]));
    net.send(key(), "Thanks", 10).unwrap();
    assert!(states(&net).eq([Delivered, Read, Read, Queued]));
    net.store
        .write(|tx| Ok(support::fetched(tx, net.network, id, 4)?))
        .unwrap();
    assert!(states(&net).eq([Delivered, Read, Read, Delivered]));
}

#[test]
fn an_ended_conversation_reopens_for_two_weeks() {
    let net = Net::new();
    let owner = staff();
    let id = net.send(key(), "Help", 0).unwrap().ticket;
    net.step(id, owner, Step::Claim, 1).unwrap();
    net.step(id, owner, Step::Resolve, 2).unwrap();
    let back = net.send(key(), "Not yet", 10).unwrap();
    assert_eq!((back.ticket, back.start), (id, Start::Reopened));
    assert_eq!(net.ticket(id).state, State::WaitingStaff);
    assert_eq!(net.ticket(id).assignee, Some(owner.account));
    net.step(id, owner, Step::Close, 20).unwrap();
    let limit = 20 + REOPEN.as_secs();
    let back = net.send(key(), "Again", limit - 1).unwrap();
    assert_eq!((back.ticket, back.start), (id, Start::Reopened));
    assert_eq!(net.ticket(id).state, State::Unassigned);
    net.step(id, owner, Step::Close, limit).unwrap();
    let new = net.send(key(), "New", limit + REOPEN.as_secs()).unwrap();
    assert_ne!(new.ticket, id);
    assert_eq!(new.start, Start::Opened);
    // Staff cannot open a second one next to it, and are not offered to.
    let offered = || net.thread(id).actions.contains(&Action::Reopen);
    assert!(!offered());
    let later = limit + REOPEN.as_secs() + 1;
    assert_eq!(
        code(net.step(id, owner, Step::Reopen, later)),
        ErrorCode::Conflict
    );
    net.step(new.ticket, owner, Step::Close, later).unwrap();
    assert!(offered());
    net.step(id, owner, Step::Reopen, later).unwrap();
    let next = net.send(key(), "Here", later + 5).unwrap();
    assert_eq!((next.ticket, next.start), (id, Start::Continued));
}

#[test]
fn notes_stay_out_of_everything_a_player_reads() {
    let net = Net::new();
    let (owner, next) = (staff(), staff());
    let lead = lead();
    let id = net.send(key(), "Help", 0).unwrap().ticket;
    net.step(id, owner, Step::Claim, 1).unwrap();
    net.reply(id, owner, key(), "first", 2).unwrap();
    net.note(id, owner, "SECRET-NOTE");
    net.step(id, lead, Step::Assign(next.account), 3).unwrap();
    net.reply(id, next, key(), "second", 4).unwrap();
    net.step(id, next, Step::Close, 5).unwrap();
    net.send(key(), "Back", 9).unwrap();
    let seen = net
        .store
        .read(|tx| {
            Ok(serde_json::to_string(&(
                support::mine(tx, net.network, net.player, 50, net.at(0))?,
                support::queued(tx, net.network, id, 50)?,
                privacy::export(tx, net.subject(None), net.cutoffs(9), |_| {
                    Ok(privacy::Protection::Ordinary)
                })?,
            ))
            .unwrap())
        })
        .unwrap();
    assert!(seen.contains("first") && seen.contains("second"));
    assert!(!seen.contains("SECRET-NOTE"), "{seen}");
    for account in [owner.account, next.account, lead.account] {
        assert!(!seen.contains(&account.to_string()), "{seen}");
    }
    // Nor does the transcript staff copy from hold it.
    assert_eq!(net.bodies(id), ["Help", "first", "second", "Back"]);
    let notes = net
        .store
        .read(|tx| Ok(support::notes(tx, net.network, id)?))
        .unwrap();
    assert_eq!(notes.len(), 1);
}

#[test]
fn a_player_is_limited_and_sees_plain_states() {
    let net = Net::new();
    let id = net.send(key(), "0", 0).unwrap().ticket;
    assert_eq!(code(net.send(key(), "x", 1)), ErrorCode::RateLimited);
    let gap = SPACING.as_secs();
    for n in 1..BURST as u64 {
        net.send(key(), "x", n * gap).unwrap();
    }
    assert_eq!(
        code(net.send(key(), "x", BURST as u64 * gap)),
        ErrorCode::RateLimited
    );
    net.send(key(), "x", 600 + gap).unwrap();
    for bad in [
        "",
        "  ",
        "a\nb",
        "a§kb",
        "a\u{202e}b",
        "a\u{200e}b",
        "a\u{200f}b",
        "a\u{61c}b",
        "a\u{2066}b",
        "a\u{2028}b",
        &"x".repeat(513),
    ] {
        assert_eq!(code(net.send(key(), bad, 2000)), ErrorCode::InvalidInput);
    }
    net.step(id, lead(), Step::Escalate, 2000).unwrap();
    let mine = net
        .store
        .read(|tx| Ok(support::mine(tx, net.network, net.player, 5, net.at(2000))?))
        .unwrap()
        .unwrap();
    assert_eq!(mine.state, PlayerState::WaitingForStaff);
    assert_eq!(mine.messages.len(), 5);
}

#[test]
fn insights_count_one_reply_and_one_ending_per_cycle() {
    use atoll_store::insights::activity;
    use atoll_types::insights::Range;

    let net = Net::new();
    let owner = lead();
    let ticket = net.send(key(), "private question", 0).unwrap().ticket;
    net.step(ticket, owner, Step::Claim, 1).unwrap();
    let reply = key();
    net.reply(ticket, owner, reply, "private reply", 10)
        .unwrap();
    net.reply(ticket, owner, reply, "private reply", 11)
        .unwrap();
    net.step(ticket, owner, Step::Resolve, 30).unwrap();
    net.step(ticket, owner, Step::Close, 35).unwrap();
    net.step(ticket, owner, Step::Reopen, 60).unwrap();
    net.step(ticket, owner, Step::Claim, 65).unwrap();
    net.reply(ticket, owner, key(), "next reply", 90).unwrap();
    net.step(ticket, owner, Step::Close, 120).unwrap();
    let now = net.at(150);
    let check = || {
        let totals = net
            .store
            .read(|tx| activity(tx, net.network, None, Range::Hours24, now))
            .unwrap();
        assert_eq!(totals.first_reply.samples, 1);
        assert_eq!(totals.resolution.samples, 2);
        assert_eq!(totals.first_reply.median_seconds, Some(10));
        assert_eq!(totals.resolution.median_seconds, Some(30));
        assert_eq!(totals.resolution.p90_seconds, Some(60));
        let wire = serde_json::to_string(&totals).unwrap();
        assert!(!wire.contains("private") && !wire.contains("pref_"));
    };
    check();
}

#[test]
fn totals_follow_the_transitions() {
    let net = Net::new();
    let owner = staff();
    let id = net.send(key(), "Help", 0).unwrap().ticket;
    assert_eq!(net.totals(50).1, 50, "the longest wait");
    net.step(id, owner, Step::Claim, 10).unwrap();
    net.reply(id, owner, key(), "Hi", 100).unwrap();
    net.reply(id, owner, key(), "More", 500).unwrap();
    assert_eq!(net.totals(600).1, 0);
    net.step(id, owner, Step::Resolve, 700).unwrap();
    // Closing what is resolved is not a second end.
    net.step(id, owner, Step::Close, 9_000).unwrap();
    let (counters, _) = net.totals(9_000);
    let measured = |d: &Durations| (d.count, d.total_seconds, d.percentile(50));
    assert_eq!(measured(&counters.first_reply), (1, 100, 300));
    assert_eq!(measured(&counters.resolution), (1, 700, 900));
    let stored: u64 = counters.states.values().sum();
    assert_eq!((stored, counters.states[&State::Closed]), (1, 1));
}

#[test]
fn erasure_and_retention_remove_the_bodies() {
    let net = Net::new();
    let owner = staff();
    let id = net.send(key(), "Help", 0).unwrap().ticket;
    net.step(id, owner, Step::Claim, 1).unwrap();
    net.reply(id, owner, key(), "Hi", 2).unwrap();
    net.note(id, owner, "note");
    let ordinary = |_| Ok(privacy::Protection::Ordinary);
    // Another player's erasure with this staff account replaces the account.
    let other = privacy::Subject {
        reference: PlayerRef::generate(),
        ..net.subject(Some(owner.account))
    };
    net.store
        .write(|tx| Ok(privacy::erase(tx, other, net.at(3), ordinary)?))
        .unwrap();
    let thread = net.thread(id);
    assert_eq!(thread.ticket.state, State::Unassigned);
    assert!(
        net.store
            .read(|tx| Ok(support::notes(tx, net.network, id)?))
            .unwrap()
            .is_empty()
    );
    assert_eq!(net.bodies(id), ["Help", "Hi"]);
    let staff_side = serde_json::to_string(&thread).unwrap();
    assert!(!staff_side.contains(&owner.account.to_string()));
    assert!(
        !net.store
            .read(|tx| Ok(privacy::discover(tx, other)?))
            .unwrap()
    );

    // A solved conversation of an erased account goes back to everyone.
    net.step(id, owner, Step::Claim, 3).unwrap();
    net.step(id, owner, Step::Resolve, 3).unwrap();
    net.store
        .write(|tx| Ok(privacy::erase(tx, other, net.at(3), ordinary)?))
        .unwrap();
    assert_eq!(net.ticket(id).assignee, None);
    net.send(key(), "Still broken", 4).unwrap();
    assert_eq!(net.ticket(id).state, State::Unassigned);
    net.step(id, staff(), Step::Claim, 4).unwrap();

    // A hold keeps it, the player's erasure removes it in any state.
    let who = net.subject(None);
    let erase = |protection| {
        net.store
            .write(|tx| Ok(privacy::erase(tx, who, net.at(4), |_| Ok(protection))?))
            .unwrap()
            .len()
    };
    assert_eq!(erase(privacy::Protection::Held), 0);
    assert_eq!(net.bodies(id).len(), 3);
    assert_eq!(erase(privacy::Protection::Ordinary), 1);
    let gone = net
        .store
        .read(|tx| Ok(support::thread(tx, net.network, id, staff(), None, 10)));
    assert_eq!(code(gone.unwrap()), ErrorCode::NotFound);
    let pending = net.store.read(|tx| Ok(support::pending(tx, net.network)?));
    assert!(pending.unwrap().is_empty());

    let id = net.send(key(), "Later", 100).unwrap().ticket;
    net.step(id, owner, Step::Close, 200).unwrap();
    let retain = |seconds| {
        net.store
            .write(|tx| {
                Ok(privacy::retain(
                    tx,
                    net.at(seconds),
                    net.cutoffs(seconds),
                    ordinary,
                )?)
            })
            .unwrap()
            .len()
    };
    assert_eq!(retain(199 + KEEP.as_secs()), 0);
    assert_eq!(retain(200 + KEEP.as_secs()), 1);
    // One that never ended goes too, counted from its last change.
    let id = net.send(key(), "Open", 300).unwrap().ticket;
    net.step(id, owner, Step::Claim, 400).unwrap();
    assert_eq!(retain(399 + KEEP.as_secs()), 0);
    assert_eq!(retain(400 + KEEP.as_secs()), 1);
    let left = net
        .store
        .read(|tx| Ok(support::list(tx, net.network, Filter::Ended, 10)?))
        .unwrap();
    assert!(left.is_empty());
}

#[test]
fn erasing_a_staff_account_does_not_extend_conversation_retention() {
    let net = Net::new();
    let owner = staff();
    let id = net.send(key(), "Help", 0).unwrap().ticket;
    net.step(id, owner, Step::Claim, 1).unwrap();
    let staff = privacy::Subject {
        reference: PlayerRef::generate(),
        ..net.subject(Some(owner.account))
    };
    let ordinary = |_| Ok(privacy::Protection::Ordinary);
    let released = |_| Ok(privacy::Protection::Pending);
    let player = net.subject(None);
    net.store
        .write(|tx| {
            assert!(privacy::export(tx, player, net.cutoffs(3), released)?.is_empty());
            privacy::erase(tx, staff, net.at(3), ordinary)?;
            let limits = net.cutoffs(1 + KEEP.as_secs());
            assert!(privacy::export(tx, player, limits, ordinary)?.is_empty());
            assert_eq!(privacy::preview(tx, limits, ordinary)?, 1);
            Ok(())
        })
        .unwrap();
    net.step(id, owner, Step::Claim, 4).unwrap();
    net.store
        .write(|tx| {
            privacy::erase(tx, staff, net.at(5), released)?;
            assert!(support::thread(tx, net.network, id, owner, None, 10).is_err());
            Ok(())
        })
        .unwrap();
}

#[test]
fn message_and_note_expiry_preserves_retries_and_excludes_other_people_from_exports() {
    let net = Net::new();
    let owner = staff();
    let first = key();
    let sent = net.send(first, "old question", 0).unwrap();
    let id = sent.ticket;
    net.step(id, owner, Step::Claim, 1).unwrap();
    net.reply(id, owner, key(), "other person's words", 2)
        .unwrap();
    let note = key();
    net.store
        .write(|tx| {
            support::note(
                tx,
                net.network,
                id,
                owner.account,
                note,
                "private note",
                net.at(3),
            )?;
            Ok(())
        })
        .unwrap();
    net.send(key(), "current question", 4).unwrap();
    let cutoffs = privacy::Cutoffs {
        conversations: net.at(3),
        messages: net.at(0),
        notes: net.at(3),
    };
    let ordinary = |_| Ok(privacy::Protection::Ordinary);
    let held = |_| Ok(privacy::Protection::Held);
    let export = |limits| {
        net.store
            .read(|tx| Ok(privacy::export(tx, net.subject(None), limits, ordinary)?))
            .unwrap()
    };
    let rows = export(cutoffs);
    assert_eq!(rows[0]["messages"].as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["messages"][0]["body"], "current question");
    for private in ["old question", "other person's words", "private note"] {
        assert!(!rows[0].to_string().contains(private));
    }
    assert!(
        export(privacy::Cutoffs {
            conversations: net.at(4),
            ..cutoffs
        })
        .is_empty()
    );
    net.store
        .write(|tx| {
            assert_eq!(privacy::preview(tx, cutoffs, held)?, 0);
            assert!(privacy::retain(tx, net.at(10), cutoffs, held)?.is_empty());
            assert_eq!(support::notes(tx, net.network, id)?.len(), 1);
            assert_eq!(privacy::preview(tx, cutoffs, ordinary)?, 1);
            assert_eq!(
                privacy::retain(tx, net.at(10), cutoffs, ordinary)?,
                [(net.network, id)]
            );
            assert_eq!(privacy::preview(tx, cutoffs, ordinary)?, 0);
            assert!(support::notes(tx, net.network, id)?.is_empty());
            assert!(
                support::note(
                    tx,
                    net.network,
                    id,
                    owner.account,
                    note,
                    "repeat",
                    net.at(11)
                )
                .is_err()
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(net.send(first, "repeat", 12).unwrap().seq, sent.seq);
    assert_eq!(net.thread(id).messages.len(), 2);
    assert_eq!(net.queued(id), [(2, "other person's words".to_owned())]);
    net.store
        .write(|tx| {
            let later = privacy::Cutoffs {
                messages: net.at(2),
                ..cutoffs
            };
            privacy::retain(tx, net.at(13), later, ordinary)?;
            assert!(support::pending(tx, net.network)?.is_empty());
            Ok(())
        })
        .unwrap();
    assert!(net.queued(id).is_empty());
    assert_eq!(net.thread(id).messages[0].seq, 3);
    assert_eq!(export(net.cutoffs(13)), rows);
}
