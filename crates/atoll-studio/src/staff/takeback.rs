//! What keeps a player out or quiet now, and the way to end it. The line
//! stands in the panel of a player, the table on the page of all players.
use atoll_client::Client;
use atoll_types::{
    ApiError, CaseId, ErrorCode, Timestamp,
    moderation::SanctionId,
    players::PlayerRef,
    sanctions::{Details as Explained, OwnLimits, SanctionPage},
};
use atoll_ui::{
    Button, ButtonVariant, Choice, Modal, ModalKind, Select, TextField,
    page::{Details, Trouble},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Roster, Workspace,
    history::{moment, use_now},
    problem,
    sanctions::{LENGTHS, Past, What, seconds},
};
use crate::{
    actions::Feedback,
    instances::read,
    live::reads::{use_kept, warning},
    player::PlayerName,
    support::{
        Workload, accounts,
        inbox::rescue_focus,
        timeline::decision::{PERMANENT_WARNING, same_terms},
    },
};

/// The server says this whenever two people take part. Studio offers the
/// button only to somebody who is that other person, or who may do it alone.
const INDEPENDENT: &str = "An independent staff reviewer must confirm this change.";
const OWN: &str = "You take back a decision of your own. The history and the audit log say so.";

/// Whether the reader may end a decision, or why not.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Undo {
    Offered {
        own: bool,
    },
    /// They made it, and only an owner takes back a decision of their own.
    Own,
    /// They made it, and the player has asked for somebody else.
    Appealed,
    No,
}

fn undo(past: &Past, limits: Option<&OwnLimits>, appealed: bool) -> Undo {
    let Some(own) = limits else { return Undo::No };
    let long = match past.decided_until {
        None => !own.permanent,
        Some(end) => end
            .duration_since(past.starts)
            .is_none_or(|length| length.as_secs() > own.max_duration_seconds),
    };
    if long || !own.actions.iter().any(|name| name == past.what.id()) {
        return Undo::No;
    }
    if !past.by.contains(&own.account) {
        Undo::Offered { own: false }
    } else if !own.own_decisions {
        Undo::Own
    } else if appealed {
        Undo::Appealed
    } else {
        Undo::Offered { own: true }
    }
}

/// The lines under the name of a player, only while something is active.
#[component]
pub(crate) fn Active(
    name: String,
    past: Vec<Past>,
    limits: Option<OwnLimits>,
    /// Reports of this player that hold an appeal nobody has decided.
    appealed: Vec<CaseId>,
) -> Element {
    let now = use_now();
    let past: Vec<_> = past.into_iter().filter(|past| past.active(now)).collect();
    // The pressed button leaves with its line.
    let mut shown = use_signal(|| 0usize);
    let left = past.len();
    use_effect(use_reactive!(|left| {
        if left < *shown.peek() {
            rescue_focus("player-heading");
        }
        shown.set(left);
    }));
    rsx! {
        for past in past {
            div { key: "{past.id}", class: "players-active",
                p { strong { "{past.state(now)}" } " · “{past.reason}”" }
                End { id: "undo-{past.id}", name: name.clone(), appealed: appealed.contains(&past.case), past, limits: limits.clone() }
            }
        }
    }
}

#[component]
fn End(
    /// The panel of a player opens beside the list, and both show this button.
    id: String,
    name: String,
    past: Past,
    limits: Option<OwnLimits>,
    appealed: bool,
) -> Element {
    let workspace = use_context::<Workspace>();
    let catalog = workspace.catalog.read();
    let mut asking = use_signal(|| false);
    let can = |operation| super::offers(&catalog, operation);
    if !can("sanction.revoke") || !can("sanction.explain") {
        return rsx! {};
    }
    match undo(&past, limits.as_ref(), appealed) {
        Undo::Offered { own } => rsx! {
            Button { id, label: past.what.undo(), variant: ButtonVariant::Secondary,
                disabled: !workspace.connected(), on_press: move |_| asking.set(true) }
            if asking() {
                TakeBack { name, past, own, shorten: can("sanction.reduce"), on_close: move |_| asking.set(false) }
            }
        },
        Undo::Own => rsx! {
            p { class: "ui-caption", "You did this yourself, so somebody else from the team has to lift it." }
        },
        Undo::Appealed => rsx! {
            p { class: "ui-caption", "{name} appealed against this, so somebody else from the team decides." }
        },
        Undo::No => rsx! {},
    }
}

/// How one attempt ended.
#[derive(Debug, PartialEq)]
enum Ended {
    Done,
    /// The plan says something that the question did not.
    Ask(Vec<String>),
}

/// Read the decision again, plan and apply. An attempt whose answer got lost
/// shows up in that read, so another press never changes anything twice.
async fn end(
    client: &Client,
    past: &Past,
    length: Option<u64>,
    reason: &str,
    accepted: &[String],
) -> Result<Ended, ApiError> {
    let now: Explained = read(client, "sanction.explain", &json!({"id":past.id})).await?;
    let changes = now.sanction.adjustments.len();
    if now.current.is_none() {
        return Ok(Ended::Done);
    }
    if changes != past.later.len() {
        // Somebody shortened it since the question. That is our own lost
        // answer only if it says the same.
        return match (length, now.sanction.adjustments.last()) {
            (Some(_), Some(last))
                if changes == past.later.len() + 1 && last.decision.reason == reason =>
            {
                Ok(Ended::Done)
            }
            _ => Err(ApiError::new(ErrorCode::Conflict, "The decision changed")),
        };
    }
    let mut input = json!({"subject":past.subject,"id":past.id,
        "expected_revision":now.subject_revision,"reason":reason});
    let operation = if let Some(length) = length {
        input["duration_seconds"] = json!(length);
        "sanction.reduce"
    } else {
        "sanction.revoke"
    };
    let plan = client.plan(operation, &input).await?;
    let impact = &plan.impact;
    if !same_terms(&impact.changes["proposal"], &input)
        || impact.approvals != ["Human confirmation"]
        || impact.cost.is_some()
        || impact.migration.is_some()
    {
        return Err(ApiError::new(ErrorCode::Conflict, "Unexpected plan"));
    }
    let mut news: Vec<_> = impact
        .warnings
        .iter()
        .filter(|text| ![INDEPENDENT, OWN, PERMANENT_WARNING].contains(&text.as_str()))
        .cloned()
        .collect();
    news.retain(|text| !accepted.contains(text));
    if !news.is_empty() {
        return Ok(Ended::Ask(news));
    }
    client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(operation, &input, plan.plan_id, None)
        .await?;
    Ok(Ended::Done)
}

fn trouble(error: &ApiError) -> String {
    match error.code {
        ErrorCode::Forbidden => {
            "You can’t end this one. Somebody else from the team has to do it.".into()
        }
        _ => problem(error),
    }
}

#[component]
fn TakeBack(
    name: String,
    past: Past,
    own: bool,
    shorten: bool,
    on_close: EventHandler<()>,
) -> Element {
    let workspace = use_context::<Workspace>();
    let mut changes = use_context::<Workload>().changes;
    let feedback = use_context::<Feedback>();
    let router = router();
    let mut reason = use_signal(|| "Taken back".to_owned());
    let mut when = use_signal(|| "now".to_owned());
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut news = use_signal(Vec::<String>::new);
    let now = use_now();
    let undo = past.what.undo();
    let left = past
        .until
        .map(|end| end.duration_since(now).map_or(0, |left| left.as_secs()));
    let mut times = vec![Choice::new("now", "Now")];
    if shorten {
        times.extend(
            LENGTHS
                .into_iter()
                .filter(|(value, _)| {
                    seconds(value).is_some_and(|length| left.is_none_or(|left| length < left))
                })
                .map(|(value, label)| Choice::new(value, format!("In {label}"))),
        );
    }
    let length = seconds(&when());
    // "in 1 hour", or nothing for at once.
    let later = length
        .and_then(|_| times.iter().find(|choice| choice.id == when()))
        .map(|choice| choice.label.to_lowercase());
    let button = later
        .as_ref()
        .map_or_else(|| undo.to_owned(), |later| format!("{undo} {later}"));
    let effect = match past.what {
        What::Ban => format!("{name} can join again"),
        What::Mute => format!("{name} can write again"),
        _ => format!("{name} can go everywhere again"),
    };
    let explanation = format!(
        "{effect} {}. The {} stays in the history.",
        later.as_deref().unwrap_or("at once"),
        past.what.thing()
    );
    let id = past.id;
    let press = {
        move |_| {
            let text = reason().trim().to_owned();
            if *busy.peek() || text.is_empty() || !workspace.connected() {
                return;
            }
            busy.set(true);
            error.set(None);
            let (past, effect, accepted) = (past.clone(), effect.clone(), news());
            let client = (workspace.client)();
            let address = router.full_route_string();
            spawn(async move {
                let result = end(&client, &past, length, &text, &accepted).await;
                busy.set(false);
                match result {
                    Ok(Ended::Done) => {
                        let at = length.and_then(|length| {
                            Timestamp::now().checked_add(std::time::Duration::from_secs(length))
                        });
                        feedback.saved(
                            at.map_or_else(
                                || format!("{effect}."),
                                |at| format!("{effect} at {}.", moment(at, Timestamp::now())),
                            ),
                            address,
                        );
                        changes += 1;
                        on_close.call(());
                    }
                    Ok(Ended::Ask(texts)) => news.write().extend(texts),
                    Err(failure) => error.set(Some(trouble(&failure))),
                }
            });
        }
    };
    rsx! {
        Modal { id: "undo-question", title: "{undo} {name}?", kind: ModalKind::Form, pending: busy(),
            on_dismiss: move |_| on_close.call(()),
            actions: rsx! {
                Button { id: "undo-confirm", label: button, variant: ButtonVariant::Primary,
                    disabled: reason().trim().is_empty() || !workspace.connected(),
                    pending: busy().then(|| "Saving".to_owned()), on_press: press }
            },
            div { class: "ui-stack", "data-decision": "{id}",
                p { "{explanation}" }
                if own { p { "You decided this yourself. The history says so." } }
                TextField { id: "undo-reason", label: "Why (only the team sees it)", value: reason(),
                    max_length: 256, on_edit: move |text| reason.set(text) }
                if times.len() > 1 {
                    Select { id: "undo-kind", label: "When", value: when(), options: times,
                        on_select: move |value| when.set(value) }
                }
                for text in news() { p { role: "alert", "{text}" } }
                if let Some(text) = error() { p { role: "alert", "{text}" } }
            }
        }
    }
}

#[derive(Clone, Default)]
struct Stopped {
    rows: Vec<Past>,
    limits: Option<OwnLimits>,
    appealed: Vec<SanctionId>,
    /// There are more decisions than this page reads.
    partial: bool,
    /// Few enough to read them again every minute.
    small: bool,
}

#[derive(Deserialize)]
struct Pending {
    sanction: SanctionId,
}

/// The server answers with 32 decisions at a time, from the first one on.
const PAGES: usize = 64;

async fn stopped(client: &Client, appeals: bool) -> Result<Stopped, ApiError> {
    let mut found = Stopped::default();
    let now = Timestamp::now();
    let mut after = 0;
    for page in 0.. {
        if page == PAGES {
            found.partial = true;
            break;
        }
        // Without an instant from this clock: a server that is behind it
        // would leave out what was decided a moment ago.
        let answer: SanctionPage = read(client, "sanction.search", &json!({"after":after})).await?;
        found
            .rows
            .extend(answer.items.into_iter().map(Past::from).filter(|past| {
                !past.taken_back
                    && matches!(past.what, What::Ban | What::Mute | What::Confine)
                    && past.until.is_none_or(|end| end > now)
            }));
        found.limits = answer.limits;
        match answer.next_after {
            Some(next) if next > after => after = next,
            _ => break,
        }
    }
    found.small = after <= 64;
    found.rows.reverse();
    // Only an owner meets their own decisions with a button, and only an
    // appeal takes it away again.
    if appeals
        && found.limits.as_ref().is_some_and(|own| {
            own.own_decisions && found.rows.iter().any(|past| past.by.contains(&own.account))
        })
    {
        let pending: Vec<Pending> = read(
            client,
            "moderation.appeal.list",
            &json!({"pending":true,"limit":100}),
        )
        .await?;
        found.appealed = pending.into_iter().map(|appeal| appeal.sanction).collect();
    }
    Ok(found)
}

/// "2 people are banned, 1 is muted".
fn summary(rows: &[Past], partial: bool) -> String {
    let mut parts = Vec::new();
    for (what, done) in [
        (What::Ban, "banned"),
        (What::Mute, "muted"),
        (What::Confine, "kept in one place"),
    ] {
        let people: std::collections::BTreeSet<PlayerRef> = rows
            .iter()
            .filter(|past| past.what == what)
            .map(|past| past.subject)
            .collect();
        let verb = if people.len() == 1 { "is" } else { "are" };
        let noun = match (parts.is_empty(), people.len()) {
            (true, 1) => " person",
            (true, _) => " people",
            _ => "",
        };
        if !people.is_empty() {
            parts.push(format!(
                "{}{noun} {verb} {done}",
                atoll_ui::format_number(people.len() as u64)
            ));
        }
    }
    let text = parts.join(", ");
    if partial {
        format!("At least {text}")
    } else {
        text
    }
}

/// One quiet line on the page of all players, only when it is true.
#[component]
pub(crate) fn StoppedPlayers() -> Element {
    let workspace = use_context::<Workspace>();
    let roster = use_context::<Roster>();
    let own = use_context::<Workload>().own;
    let allowed = super::use_allowed("sanction.search");
    let appeals = super::use_allowed("moderation.appeal.list");
    let accounts = accounts::use_accounts();
    let now = use_now();
    let (mut found, delay) = use_kept(move || async move {
        own();
        if !allowed() {
            return Ok(Stopped::default());
        }
        crate::live::wait_until_visible().await;
        stopped(&(workspace.client)(), appeals()).await
    });
    use_future(move || async move {
        loop {
            super::minute().await;
            let small = matches!(&*found.peek(), Some(Ok(data)) if data.small);
            if small && !found.pending() {
                found.restart();
            }
        }
    });
    // The pressed button leaves with its row.
    let mut shown = use_signal(|| 0usize);
    use_effect(move || {
        let left = match &*found.read() {
            Some(Ok(data)) => data.rows.len(),
            _ => return,
        };
        if left < *shown.peek() {
            rescue_focus(if left == 0 {
                "player-name"
            } else {
                "players-stopped"
            });
        }
        shown.set(left);
    });
    let view = found.read();
    let data = match &*view {
        None => return rsx! {},
        Some(Err(error)) => {
            return rsx! {
                Trouble { title: "Couldn’t load who is banned or muted", body: problem(error),
                    on_retry: move |_| found.restart() }
            };
        }
        Some(Ok(data)) => data,
    };
    let rows: Vec<_> = data
        .rows
        .iter()
        .filter(|past| past.active(now))
        .cloned()
        .collect();
    if rows.is_empty() {
        return rsx! { {warning(delay, "who is banned or muted")} };
    }
    // Every element keeps its role where the narrow layout stacks the cells.
    rsx! {
        {warning(delay, "who is banned or muted")}
        div { id: "players-stopped", tabindex: "-1",
            Details { label: summary(&rows, data.partial),
                table { class: "players-table players-stopped", role: "table", aria_label: "Banned or muted",
                    thead { role: "rowgroup", tr { role: "row",
                        th { scope: "col", role: "columnheader", "Name" }
                        th { scope: "col", role: "columnheader", "What" }
                        th { scope: "col", role: "columnheader", "Why" }
                        th { scope: "col", role: "columnheader", "By" }
                        td { role: "cell" }
                    } }
                    tbody { role: "rowgroup",
                        for past in rows {
                            tr { key: "{past.id}", role: "row",
                                th { scope: "row", role: "rowheader", PlayerName { reference: past.subject } }
                                td { role: "cell", "{past.state(now)}" }
                                td { role: "cell", "“{past.reason}”" }
                                td { role: "cell", "{accounts::name(&accounts, &past.by[1].to_string())}" }
                                td { role: "cell",
                                    End { id: "stopped-undo-{past.id}",
                                        name: roster.name(past.subject).unwrap_or_else(|| "this player".into()),
                                        appealed: data.appealed.contains(&past.id), limits: data.limits.clone(), past }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::AccountId;
    use std::time::Duration;

    fn past(what: What, by: AccountId, length: Option<u64>) -> Past {
        let now = Timestamp::now();
        let until = length.map(|length| now.checked_add(Duration::from_secs(length)).unwrap());
        Past {
            id: SanctionId::generate(),
            subject: PlayerRef::generate(),
            case: CaseId::generate(),
            at: now,
            what,
            reason: "Griefing".into(),
            by: [by, by],
            starts: now,
            decided_until: until,
            until,
            taken_back: false,
            later: vec![],
        }
    }

    #[test]
    fn a_button_only_where_the_server_lets_this_person_end_it() {
        let (me, other) = (AccountId::generate(), AccountId::generate());
        let mut own = OwnLimits {
            account: me,
            actions: vec!["ban".into(), "mute".into()],
            max_duration_seconds: 86_400,
            permanent: false,
            own_decisions: false,
        };
        let check = |past: &Past, own: &OwnLimits, appealed| undo(past, Some(own), appealed);
        let theirs = past(What::Ban, other, Some(600));
        let mine = past(What::Ban, me, Some(600));
        assert_eq!(check(&theirs, &own, false), Undo::Offered { own: false });
        // Whoever took no part may also do it while an appeal waits.
        assert_eq!(check(&theirs, &own, true), Undo::Offered { own: false });
        assert_eq!(check(&mine, &own, false), Undo::Own);
        for beyond in [
            past(What::Ban, other, None),
            past(What::Ban, other, Some(604_800)),
            past(What::Confine, other, Some(600)),
        ] {
            assert_eq!(check(&beyond, &own, false), Undo::No);
        }
        assert_eq!(undo(&theirs, None, false), Undo::No);
        own.permanent = true;
        own.own_decisions = true;
        assert_eq!(check(&mine, &own, false), Undo::Offered { own: true });
        assert_eq!(check(&mine, &own, true), Undo::Appealed);
        assert_eq!(
            check(&past(What::Mute, me, None), &own, false),
            Undo::Offered { own: true }
        );
    }

    #[test]
    fn the_line_counts_people_and_not_decisions() {
        let by = AccountId::generate();
        let ban = past(What::Ban, by, None);
        let mut again = past(What::Ban, by, Some(600));
        again.subject = ban.subject;
        let mute = past(What::Mute, by, Some(600));
        assert_eq!(
            summary(&[ban.clone(), again.clone()], false),
            "1 person is banned"
        );
        assert_eq!(
            summary(
                &[ban, again, past(What::Ban, by, None), mute.clone()],
                false
            ),
            "2 people are banned, 1 is muted"
        );
        assert_eq!(summary(&[mute], true), "At least 1 person is muted");
    }
}
