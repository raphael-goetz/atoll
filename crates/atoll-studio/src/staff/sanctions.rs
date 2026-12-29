//! Kick, mute, ban and warn. The server wants a report and the exact revision
//! of the player for every decision. Studio writes that report by itself, so
//! that a person answers one question.
use crate::staff::history::{When, moment};
use std::time::Duration;

use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, Timestamp,
    moderation::{EVERY_CHANNEL, Explanation, SanctionId, SanctionKind, SanctionScope},
    players::{PlayerRef, SessionEpoch},
    sanctions::{OwnLimits, Sanction, SanctionPage},
};
use atoll_ui::{Button, ButtonVariant, Choice, Select, TextField, page::Details};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Change, Roster, Workspace, offers};
use crate::{
    instances::{Proposal, read},
    support::{
        Workload,
        timeline::decision::{Decision, ISSUE, OPEN, PERMANENT_WARNING, Said, Steps},
    },
};

pub(crate) const LENGTHS: [(&str, &str); 5] = [
    ("600", "10 minutes"),
    ("3600", "1 hour"),
    ("86400", "1 day"),
    ("604800", "7 days"),
    ("forever", "For ever"),
];

/// Every chat that ships with Atoll by its name, and the value that stands for
/// all of them and for the chats an owner defined. Programs from before that
/// value still find the names.
const CHATS: [&str; 7] = [
    "public",
    "global",
    "direct",
    "party",
    "clan",
    "team",
    EVERY_CHANNEL,
];

pub(crate) fn seconds(length: &str) -> Option<u64> {
    LENGTHS.iter().find(|(value, _)| *value == length)?;
    length.parse().ok()
}

pub(crate) fn issue_input(
    subject: PlayerRef,
    revision: u64,
    case: Option<CaseId>,
    reason: &str,
    kind: SanctionKind,
    duration: Option<u64>,
) -> Value {
    json!({
        "subject": subject,
        "expected_revision": revision,
        "case_id": case,
        "reason": reason,
        "address": null,
        "kind": kind,
        "scope": SanctionScope::Network,
        "explanation": Explanation::plain(reason),
        "duration_seconds": duration
    })
}

/// Older servers require absolute times. Translate only before planning,
/// never after approval, and retain the exact input the server accepted.
fn legacy_input(operation: &str, input: &Value, now: Timestamp) -> Option<Value> {
    let mut legacy = input.clone();
    let terms = match operation {
        "sanction.issue" => &mut legacy,
        "moderation.appeal.decide" => legacy.pointer_mut("/outcome/reduce")?,
        _ => return None,
    };
    let duration = terms.as_object_mut()?.remove("duration_seconds")?;
    if operation == "sanction.issue" {
        terms["starts_at"] = json!(now);
    }
    terms["expires_at"] = if duration.is_null() && operation == "sanction.issue" {
        Value::Null
    } else {
        json!(now.checked_add(Duration::from_secs(duration.as_u64()?))?)
    };
    Some(legacy)
}

pub(crate) async fn plan(
    client: &atoll_client::Client,
    operation: &str,
    input: Value,
    supports_duration: bool,
) -> Result<(atoll_types::Plan, Value), ApiError> {
    match client.plan(operation, &input).await {
        Ok(plan) => Ok((plan, input)),
        Err(error) if error.code == ErrorCode::InvalidInput && !supports_duration => {
            let Some(legacy) = legacy_input(operation, &input, Timestamp::now()) else {
                return Err(error);
            };
            let plan = client.plan(operation, &legacy).await?;
            Ok((plan, legacy))
        }
        Err(error) => Err(error),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum What {
    Warn,
    Kick,
    Mute,
    Ban,
    Confine,
}

impl What {
    fn of(kind: &SanctionKind) -> Self {
        match kind {
            SanctionKind::Warn => Self::Warn,
            SanctionKind::Kick { .. } => Self::Kick,
            SanctionKind::Mute { .. } => Self::Mute,
            SanctionKind::Ban => Self::Ban,
            SanctionKind::Confine { .. } => Self::Confine,
        }
    }

    /// The name of the action in the limits of a staff member.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Kick => "kick",
            Self::Mute => "mute",
            Self::Ban => "ban",
            Self::Confine => "confine",
        }
    }

    pub(crate) fn done(self) -> &'static str {
        match self {
            Self::Warn => "Warned",
            Self::Kick => "Kicked",
            Self::Mute => "Muted",
            Self::Ban => "Banned",
            Self::Confine => "Kept in one place",
        }
    }

    pub(crate) fn undo(self) -> &'static str {
        match self {
            Self::Mute => "Unmute",
            Self::Ban => "Unban",
            _ => "Let go",
        }
    }

    pub(crate) fn thing(self) -> &'static str {
        match self {
            Self::Warn => "warning",
            Self::Kick => "kick",
            Self::Mute => "mute",
            Self::Ban => "ban",
            Self::Confine => "limit to one place",
        }
    }
}

/// A later change of one decision.
#[derive(Clone, PartialEq)]
pub(crate) struct Later {
    pub at: Timestamp,
    /// The new end. Absent when it was taken back.
    pub until: Option<Timestamp>,
    pub reason: String,
    /// The same person had decided it.
    pub own: bool,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Past {
    pub id: SanctionId,
    pub subject: PlayerRef,
    pub case: CaseId,
    pub at: Timestamp,
    pub what: What,
    pub reason: String,
    /// Who asked for it and who confirmed it.
    pub by: [AccountId; 2],
    pub starts: Timestamp,
    /// The end it was decided with, which counts for who may take it back.
    pub decided_until: Option<Timestamp>,
    pub until: Option<Timestamp>,
    pub taken_back: bool,
    pub later: Vec<Later>,
}

impl From<Sanction> for Past {
    fn from(item: Sanction) -> Self {
        let terms = item.original;
        let latest = item.adjustments.last();
        Self {
            id: terms.id,
            subject: terms.subject,
            case: item.case_id,
            at: item.issuance.decided_at,
            what: What::of(&terms.kind),
            reason: item.issuance.reason,
            by: [item.issuance.requested_by, item.issuance.confirmed_by],
            starts: terms.starts_at,
            decided_until: terms.expires_at,
            until: latest.map_or(terms.expires_at, |change| change.expires_at),
            taken_back: latest.is_some_and(|change| change.expires_at.is_none()),
            later: item
                .adjustments
                .into_iter()
                .map(|change| Later {
                    at: change.decision.decided_at,
                    until: change.expires_at,
                    reason: change.decision.reason,
                    own: change.own_decision,
                })
                .collect(),
        }
    }
}

impl Past {
    /// Whether it keeps the player from something at this moment.
    pub(crate) fn active(&self, now: Timestamp) -> bool {
        matches!(self.what, What::Mute | What::Ban | What::Confine)
            && !self.taken_back
            // The clock of the server can be ahead of this one.
            && self.starts <= now.max(self.at)
            && self.until.is_none_or(|end| end > now)
    }

    /// "Banned for ever" or "Muted until 14:20".
    pub(crate) fn state(&self, now: Timestamp) -> String {
        let done = self.what.done();
        match self.until {
            Some(end) => format!("{done} until {}", moment(end, now)),
            None => format!("{done} for ever"),
        }
    }

    pub(crate) fn line(&self, now: Timestamp) -> String {
        let done = self.what.done();
        if self.active(now) {
            self.state(now)
        } else if self.taken_back {
            format!("{done}, taken back")
        } else if matches!(self.what, What::Warn | What::Kick) {
            done.into()
        } else if self.starts > now {
            format!("{done} from {}", moment(self.starts, now))
        } else {
            format!("{done}, over")
        }
    }

    /// What the history of a player says about the later changes.
    pub(crate) fn changes(&self) -> impl Iterator<Item = (Timestamp, String)> + '_ {
        self.later.iter().map(move |change| {
            let thing = self.what.thing();
            let who = if change.own {
                " by the same person"
            } else {
                ""
            };
            let text = match change.until {
                Some(end) => format!(
                    "The {thing} was shortened{who} to {}. {}",
                    moment(end, change.at),
                    change.reason
                ),
                None => format!("The {thing} was taken back{who}. {}", change.reason),
            };
            (change.at, text)
        })
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Record {
    pub revision: u64,
    pub past: Vec<Past>,
    /// What the reader may decide. Older servers do not say it.
    pub limits: Option<OwnLimits>,
}

impl Record {
    /// Whether the reader may decide anything about a player.
    pub(crate) fn decides(&self) -> bool {
        !actions(self.limits.as_ref(), true).is_empty()
    }
}

async fn load(client: &atoll_client::Client, subject: PlayerRef) -> Result<Record, ApiError> {
    let mut revision = None;
    let mut past = Vec::new();
    let mut after = 0;
    let conflict = || {
        ApiError::new(
            ErrorCode::Conflict,
            "The earlier decisions changed. Reload them.",
        )
    };
    loop {
        let page: SanctionPage = read(
            client,
            "sanction.list",
            &json!({"subject":subject,"after":after}),
        )
        .await?;
        let current = page.subject_revision.ok_or_else(conflict)?;
        if revision.replace(current).is_some_and(|old| old != current) {
            return Err(conflict());
        }
        past.extend(page.items.into_iter().map(Past::from));
        let Some(next) = page.next_after else {
            past.reverse();
            return Ok(Record {
                revision: current,
                past,
                limits: page.limits,
            });
        };
        if next <= after {
            return Err(conflict());
        }
        after = next;
    }
}

pub(crate) fn use_record(subject: PlayerRef) -> crate::live::reads::Read<Option<Record>> {
    let workspace = use_context::<Workspace>();
    let changes = use_context::<Workload>().changes;
    let allowed = super::use_allowed("sanction.list");
    crate::live::reads::use_kept(move || async move {
        changes();
        if !allowed() {
            return Ok(None);
        }
        load(&(workspace.client)(), subject).await.map(Some)
    })
}

fn kind(action: &str, epoch: Option<SessionEpoch>) -> Option<SanctionKind> {
    match action {
        "kick" => Some(SanctionKind::Kick { epoch: epoch? }),
        "mute" => Some(SanctionKind::Mute {
            channels: CHATS.map(String::from).into(),
        }),
        "ban" => Some(SanctionKind::Ban),
        "warn" => Some(SanctionKind::Warn),
        _ => None,
    }
}

/// Who has a name now, with their live session.
#[derive(Clone, serde::Deserialize)]
struct Found {
    reference: PlayerRef,
    session: Option<SessionEpoch>,
}

impl Found {
    // The name may belong to somebody else by now.
    fn epoch(&self, subject: PlayerRef) -> Option<SessionEpoch> {
        self.session.filter(|_| self.reference == subject)
    }
}

/// The lengths this person may choose. The server refuses every other one.
fn lengths(limits: Option<&OwnLimits>) -> Vec<Choice> {
    LENGTHS
        .into_iter()
        .filter(|(value, _)| {
            limits.is_none_or(|own| {
                seconds(value).map_or(own.permanent, |length| length <= own.max_duration_seconds)
            })
        })
        .map(|(value, label)| Choice::new(value, label))
        .collect()
}

fn actions(limits: Option<&OwnLimits>, online: bool) -> Vec<Choice> {
    let timed = !lengths(limits).is_empty();
    [
        ("kick", "Kick", online),
        ("mute", "Mute", timed),
        ("ban", "Ban", timed),
        ("warn", "Warn", true),
    ]
    .into_iter()
    .filter(|(action, _, possible)| {
        *possible && limits.is_none_or(|own| own.actions.iter().any(|name| name == action))
    })
    .map(|(action, label, _)| Choice::new(action, label))
    .collect()
}

/// The words of one decision, from the button to the message afterwards.
struct Words {
    /// "Mute for 10 minutes"
    button: String,
    /// "Mute Felix for 10 minutes?"
    question: String,
    effect: String,
    /// "Felix is muted until 14:20."
    after: String,
    done: &'static str,
}

fn words(action: &str, length: &str, name: &str, now: Timestamp) -> Words {
    let label = LENGTHS
        .iter()
        .find(|(value, _)| *value == length)
        .map_or("", |(_, label)| *label);
    let end = seconds(length)
        .and_then(|length| now.checked_add(Duration::from_secs(length)))
        .map(|end| moment(end, now));
    let span = if end.is_some() {
        format!("for {label}")
    } else {
        "for ever".into()
    };
    let until = end.map_or_else(|| "for ever".into(), |end| format!("until {end}"));
    match action {
        "mute" => Words {
            button: format!("Mute {span}"),
            question: format!("Mute {name} {span}?"),
            effect: format!(
                "{name} can’t write to anybody {until}, only to the team with /support."
            ),
            after: format!("{name} is muted {until}."),
            done: "muted",
        },
        "ban" => Words {
            button: format!("Ban {span}"),
            question: format!("Ban {name} {span}?"),
            effect: format!("{name} can’t join {until}."),
            after: format!("{name} is banned {until}."),
            done: "banned",
        },
        "kick" => Words {
            button: "Kick".into(),
            question: format!("Kick {name}?"),
            effect: format!("{name} has to leave now and can join again at once."),
            after: format!("{name} was kicked."),
            done: "kicked",
        },
        _ => Words {
            button: "Warn".into(),
            question: format!("Warn {name}?"),
            effect: "Nothing else happens.".into(),
            after: format!("{name} was warned."),
            done: "warned",
        },
    }
}

/// The report that a decision belongs to.
#[derive(Clone, PartialEq)]
pub(crate) enum Under {
    /// There is none. Studio writes one with the same reason.
    Nothing,
    /// This one, which is answered with it.
    Close(Decision),
    /// This one, which stays open. The text says why.
    Leave(CaseId, String),
}

#[derive(Clone, PartialEq)]
struct Draft {
    proposal: Proposal,
    explanation: String,
    steps: Option<Steps>,
    after: String,
    said: Said,
}

#[component]
pub(crate) fn SanctionForm(
    action: Option<Signal<String>>,
    subject: PlayerRef,
    name: String,
    under: Under,
    record: Record,
    prefix: String,
) -> Element {
    let workspace = use_context::<Workspace>();
    let roster = use_context::<Roster>();
    let mut changes = use_context::<Workload>().changes;
    let local_action = use_signal(|| "mute".to_owned());
    let mut chosen = action.unwrap_or(local_action);
    let mut length = use_signal(|| "600".to_owned());
    let mut reason = use_signal(String::new);
    let mut draft = use_signal(|| None::<Draft>);
    let listed = roster
        .entry(subject)
        .and_then(|p| p.session)
        .map(|s| s.epoch);
    // The directory leaves a hidden person out, also for those who may act.
    let unlisted = use_resource(use_reactive(
        (&name, &listed.is_none()),
        move |(name, away)| async move {
            if !away {
                return None;
            }
            let input = json!({"name":name, "session":true});
            read::<Found>(&(workspace.client)(), "player.lookup", &input)
                .await
                .ok()
        },
    ));
    let epoch = listed.or_else(|| unlisted.read().as_ref()?.as_ref()?.epoch(subject));
    let limits = record.limits.as_ref();
    let options = actions(limits, epoch.is_some());
    let spans = lengths(limits);
    if options.is_empty() {
        return rsx! { p { class: "ui-caption", "{name} has to be online for this." } };
    }
    // A person can leave or lose a right while this form is open. Then the
    // choice changes in sight, before anything is confirmed.
    let action = options
        .iter()
        .find(|option| option.id == chosen())
        .or(options.first())
        .map(|option| option.id.clone())
        .unwrap_or_default();
    let span = spans
        .iter()
        .find(|option| option.id == length())
        .or(spans.first())
        .map(|option| option.id.clone())
        .unwrap_or_default();
    let selected = kind(&action, epoch);
    let timed = matches!(action.as_str(), "mute" | "ban");
    let available = under != Under::Nothing
        || [OPEN, "moderation.case.claim", "moderation.case.resolve"]
            .iter()
            .all(|operation| offers(&workspace.catalog.read(), operation));
    let disabled = !workspace.connected()
        || !available
        || selected.is_none()
        || reason().trim().is_empty()
        || reason().trim().chars().count() > 256
        || draft.read().is_some();
    let button = words(&action, &span, &name, Timestamp::now()).button;
    let revision = record.revision;
    let prepare = {
        let action = action.clone();
        let span = span.clone();
        move |_| {
            if disabled {
                return;
            }
            let Some(kind) = selected.clone() else { return };
            let said = words(&action, &span, &name, Timestamp::now());
            let duration = timed.then(|| seconds(&span)).flatten();
            let reason = reason().trim().to_owned();
            let mut scope = workspace.scope();
            scope.target = said.question;
            let case = match &under {
                Under::Nothing => None,
                Under::Close(decision) => Some(decision.case()),
                Under::Leave(case, _) => Some(*case),
            };
            let issue = issue_input(subject, revision, case, &reason, kind, duration);
            let (operation, input, steps, report) = match &under {
                Under::Nothing => (
                    OPEN,
                    json!({"subject":subject,"reason":reason}),
                    Some(Steps::New { subject, issue }),
                    "A report with this reason stays under Done.".to_owned(),
                ),
                Under::Close(decision) => (
                    ISSUE,
                    issue,
                    Some(Steps::Report(*decision)),
                    "The report is closed with it.".into(),
                ),
                Under::Leave(_, why) => (ISSUE, issue, None, why.clone()),
            };
            draft.set(Some(Draft {
                proposal: Proposal {
                    title: said.button,
                    operation,
                    input,
                    scope,
                    destructive: true,
                },
                explanation: format!("{} {name} reads: “{reason}”. {report}", said.effect),
                steps,
                after: said.after,
                said: Said {
                    player: name.clone(),
                    done: said.done,
                },
            }));
        }
    };
    rsx! {
        section { class: "ui-stack players-action", aria_label: "Kick, mute or ban",
            Select { id: "{prefix}-kind", label: "What", value: action.clone(), options, on_select: move |v| chosen.set(v) }
            if timed {
                Select { id: "{prefix}-length", label: "How long", value: span,
                    options: spans, on_select: move |v| length.set(v) }
            }
            TextField { id: "{prefix}-reason", label: "Reason shown to the player", value: reason(),
                max_length: 256, on_edit: move |v| reason.set(v) }
            if !available {
                p { class: "ui-caption", "Ask a moderator to open a report first." }
            }
            Button { id: "{prefix}-review", label: button,
                variant: ButtonVariant::Secondary, disabled, on_press: prepare }
            if let Some(Draft { proposal, explanation, steps, after, said }) = draft() {
                Change { proposal, explanation, steps, done: after, said, explained: PERMANENT_WARNING.to_owned(),
                    on_close: move |_| draft.set(None),
                    on_applied: move |_| {
                        reason.set(String::new());
                        changes += 1;
                    } }
            }
            if !record.past.is_empty() {
                h4 { "Earlier warnings, mutes and bans" }
                for past in record.past {
                    p { key: "{past.id}", strong { "{past.line(Timestamp::now())}" } " · " When { at: past.at.to_string() }
                        br {} "{past.reason}" }
                }
            }
            Details { label: "Technical details", p { "Applies across this network." } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    #[test]
    fn only_a_current_epoch_can_be_kicked_and_only_explicit_lengths_are_offered() {
        let epoch = SessionEpoch::generate();
        assert_eq!(kind("kick", None), None);
        assert_eq!(
            kind("kick", Some(epoch)),
            Some(SanctionKind::Kick { epoch })
        );
        for (index, expected) in [600, 3600, 86400, 604800].into_iter().enumerate() {
            assert_eq!(seconds(LENGTHS[index].0), Some(expected));
        }
        assert!(seconds("forever").is_none());
        assert!(seconds("30").is_none());
    }

    fn limits(actions: &[&str], longest: u64, permanent: bool) -> OwnLimits {
        OwnLimits {
            account: AccountId::generate(),
            actions: actions.iter().map(|name| (*name).into()).collect(),
            max_duration_seconds: longest,
            permanent,
            own_decisions: false,
        }
    }

    fn ids(options: Vec<Choice>) -> Vec<String> {
        options.into_iter().map(|option| option.id).collect()
    }

    #[test]
    fn nothing_beyond_the_rights_of_a_person_is_offered() {
        let every = ["warn", "kick", "mute", "ban", "confine"];
        let moderator = limits(&every, 30 * 86_400, false);
        assert_eq!(
            ids(lengths(Some(&moderator))),
            ["600", "3600", "86400", "604800"]
        );
        assert_eq!(
            ids(actions(Some(&moderator), true)),
            ["kick", "mute", "ban", "warn"]
        );
        let owner = limits(&every, u64::MAX, true);
        assert_eq!(ids(lengths(Some(&owner))).last().unwrap(), "forever");
        assert_eq!(
            ids(actions(Some(&owner), false)),
            ["mute", "ban", "warn"],
            "nobody kicks a person who is away"
        );
        let helper = limits(&["warn", "mute"], 3600, false);
        assert_eq!(ids(lengths(Some(&helper))), ["600", "3600"]);
        assert_eq!(ids(actions(Some(&helper), true)), ["mute", "warn"]);
        // Nothing is short enough, so only what has no length is left.
        let brief = limits(&every, 60, false);
        assert_eq!(ids(actions(Some(&brief), true)), ["kick", "warn"]);
        assert!(actions(Some(&limits(&[], 3600, true)), true).is_empty());
    }

    #[test]
    fn a_mute_names_every_chat() {
        let Some(SanctionKind::Mute { channels }) = kind("mute", None) else {
            panic!("a mute needs no session");
        };
        assert_eq!(
            channels,
            BTreeSet::from(
                [
                    "public",
                    "global",
                    "direct",
                    "party",
                    "clan",
                    "team",
                    "atoll:all"
                ]
                .map(String::from)
            )
        );
    }

    #[test]
    fn a_button_says_what_happens_and_for_how_long() {
        let now: Timestamp = "2026-12-27T14:10:00Z".parse().unwrap();
        let said = words("mute", "600", "Diver", now);
        assert_eq!(said.button, "Mute for 10 minutes");
        assert_eq!(said.question, "Mute Diver for 10 minutes?");
        assert_eq!(
            said.effect,
            "Diver can’t write to anybody until 14:20, only to the team with /support."
        );
        assert_eq!(said.after, "Diver is muted until 14:20.");
        let said = words("ban", "forever", "Diver", now);
        assert_eq!(said.button, "Ban for ever");
        assert_eq!(said.after, "Diver is banned for ever.");
        assert_eq!(words("kick", "600", "Diver", now).button, "Kick");
        assert_eq!(words("warn", "600", "Diver", now).question, "Warn Diver?");
    }

    #[test]
    fn a_kick_reaches_a_hidden_person_but_never_the_next_owner_of_the_name() {
        let subject = PlayerRef::generate();
        let epoch = SessionEpoch::generate();
        let found: Found =
            serde_json::from_value(json!({"reference":subject, "session":epoch})).unwrap();
        assert_eq!(found.epoch(subject), Some(epoch));
        assert_eq!(found.epoch(PlayerRef::generate()), None);
        let away: Found =
            serde_json::from_value(json!({"reference":subject, "session":null})).unwrap();
        assert_eq!(away.epoch(subject), None);
    }

    #[test]
    fn only_a_legacy_plan_gets_absolute_times() {
        let at = Timestamp::now();
        let end = at.checked_add(Duration::from_secs(600)).unwrap();
        let requested = json!({"duration_seconds":600,"kind":"ban"});
        assert_eq!(
            legacy_input("sanction.issue", &requested, at).unwrap(),
            json!({"kind":"ban","starts_at":at,"expires_at":end})
        );
        assert_eq!(requested, json!({"duration_seconds":600,"kind":"ban"}));
        assert_eq!(
            legacy_input("sanction.issue", &json!({"duration_seconds":null}), at).unwrap(),
            json!({"starts_at":at,"expires_at":null})
        );
        let reduction = json!({"outcome":{"reduce":{"duration_seconds":600}}});
        assert_eq!(
            legacy_input("moderation.appeal.decide", &reduction, at).unwrap(),
            json!({"outcome":{"reduce":{"expires_at":end}}})
        );
        assert!(legacy_input("moderation.case.resolve", &requested, at).is_none());
        assert!(
            legacy_input("sanction.issue", &json!({"duration_seconds":"unknown"}), at).is_none()
        );
    }
}
