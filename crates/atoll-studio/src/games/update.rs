//! The one dialog before a game reaches players, and what its page says while
//! the chain runs and after it stopped.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{
    Button, ButtonVariant, Modal, ModalKind, Scope,
    page::{Details, Mood, StateText},
};
use dioxus::prelude::*;
use serde_json::json;

use super::{
    actions::{Actions, way_in},
    allowed,
    bots::TEST,
    chain::{Chains, Goal, LAUNCH, Order, PUBLISH, Run, SAVE, Step, Stop},
    changes::{self, Changes, Draft},
    form::Template,
    model::Game,
    rules::Edit,
    story,
};
use crate::{instances::read, support::accounts, workspace::Session};

/// Lines of the dialog before the rest folds.
const SHOWN: usize = 6;

#[derive(Clone)]
pub(super) struct Proposal {
    order: Order,
    changes: Changes,
    tested: Tested,
    /// Fewest and most players of a round.
    players: (u32, u32),
    /// The first later step that this person cannot take.
    missing: Option<&'static str>,
    /// Somebody else has to take the draft further. Nothing starts then.
    foreign: Option<Foreign>,
}

/// A draft that this person cannot publish or save into.
#[derive(Clone)]
struct Foreign {
    /// None without the right to see accounts.
    author: Option<String>,
    token: bool,
    review: String,
}

impl Foreign {
    fn sentences(&self) -> [String; 2] {
        let who = match &self.author {
            _ if self.token => "These changes were saved by a program with a token. Only that program can send them for review in Content.".into(),
            Some(name) => format!("These changes were saved by {name}. Only {name} can go on, or send them for review in Content."),
            None => "These changes were saved by somebody else. They have to go on, or send them for review in Content.".into(),
        };
        [
            who,
            "After the approval, anyone who may publish can go on from here.".into(),
        ]
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tested {
    Passed,
    Failed,
    /// It passed before Atoll was updated.
    Earlier,
    Never,
}

fn conflict(message: &str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

/// The address that a game gets when it opens for the first time.
fn address(key: &str) -> String {
    format!("play-{}.localhost", key.replace('_', "-"))
}

/// The operations still to come, in their order.
pub(super) fn steps(game: &Game, dirty: bool) -> Vec<&'static str> {
    [
        (dirty, SAVE),
        (dirty || !game.releasable, TEST),
        (dirty || game.draft_id.is_some(), PUBLISH),
        (true, LAUNCH),
    ]
    .into_iter()
    .filter_map(|(needed, operation)| needed.then_some(operation))
    .collect()
}

/// `directory` is there for people who may see the accounts.
async fn propose(
    session: Session,
    client: Client,
    directory: Option<Client>,
    goal: Goal,
    template: Template,
    edit: Edit,
    players: (u32, u32),
) -> Result<Proposal, ApiError> {
    let key = &edit.base.key;
    let game: Game = read(&client, "game.get", &json!({"key":key})).await?;
    let dirty = edit.dirty();
    if dirty && (game.form() != edit.base.form() || game.candidate != edit.base.candidate) {
        return Err(conflict(
            "Someone changed this game while you were editing. Discard your edits to see the new rules.",
        ));
    }
    if goal == Goal::Open && game.candidate != edit.base.candidate {
        return Err(conflict(
            "Someone changed this game a moment ago. Look at it again before you open it.",
        ));
    }
    let draft = match &game.draft_id {
        Some(id) => Some(Draft::load(&client, id).await?),
        None => None,
    };
    let foreign = match &draft {
        Some(draft) if game.draft_own == Some(false) && (dirty || !draft.approved()) => {
            Some(Foreign {
                author: match &directory {
                    Some(client) => accounts::called(client, &draft.author).await,
                    None => None,
                },
                token: draft.token,
                review: super::detail::content(session.network, &game, None).to_string(),
            })
        }
        _ => None,
    };
    let input = if dirty {
        let input = edit.form.rules_input(&template);
        Some(input.map_err(|_| conflict("Check the rules first."))?)
    } else {
        None
    };
    // Some values are only known to the server. Plan the rules before the
    // dialog opens, so that a refusal marks its field.
    let planned = match &input {
        Some(input) if foreign.is_none() => Some(client.plan(SAVE, input).await?.impact.changes),
        _ => None,
    };
    let unsaved = planned.as_ref().map(|plan| (&edit.form, plan));
    let changes = match goal {
        _ if foreign.is_some() => Changes::default(),
        Goal::Update => changes::load(&client, &game, &template, unsaved).await?,
        Goal::Open => Changes {
            extras: match &game.draft_id {
                Some(draft) => changes::extras(&client, key, draft).await?,
                None => vec![],
            },
            ..Changes::default()
        },
    };
    let tested = if dirty {
        Tested::Never
    } else if game.releasable {
        Tested::Passed
    } else if game.current_report().is_some_and(|report| !report.passed()) {
        Tested::Failed
    } else if game.reports.first().is_some_and(|report| report.passed()) && draft.is_none() {
        Tested::Earlier
    } else {
        Tested::Never
    };
    let mut order = Order::new(goal, &game, draft);
    order.save = input.map(|input| (input, Box::new(game.clone())));
    if goal == Goal::Open {
        order.minimum = Some(players.0);
        order.host = Some(address(key));
    }
    let missing = steps(&game, dirty)
        .into_iter()
        .find(|operation| !allowed(session, operation));
    Ok(Proposal {
        order,
        changes,
        tested,
        players,
        missing,
        foreign,
    })
}

impl Proposal {
    fn sentences(&self) -> Vec<String> {
        let name = &self.order.name;
        let mut lines = Vec::new();
        if self.order.goal == Goal::Open {
            let (least, most) = self.players;
            let round = if least == most {
                format!("{most} players per round.")
            } else {
                format!("{least} to {most} players per round.")
            };
            lines.push(way_in(&self.order.key, &address(&self.order.key)));
            lines.push(round);
        }
        let rounds = "Rounds in progress finish as they are.";
        match (self.order.goal, self.tested) {
            (Goal::Update, Tested::Passed) => {
                lines.push(format!(
                    "The bots already passed this version. New rounds use it. {rounds}"
                ));
            }
            (Goal::Open, Tested::Passed) => {}
            (Goal::Update, tested) => {
                let first = match tested {
                    Tested::Earlier => {
                        format!(
                            "Atoll was updated since the last test, so bots play {name} first. If every check passes, new rounds use this version."
                        )
                    }
                    Tested::Failed => {
                        format!(
                            "The last test found a problem, so bots play {name} with your changes again. If every check passes, new rounds use them."
                        )
                    }
                    _ => {
                        format!(
                            "Bots play {name} with your changes first. If every check passes, new rounds use them."
                        )
                    }
                };
                lines.push(format!("{first} {rounds}"));
            }
            (Goal::Open, tested) => {
                let first = match tested {
                    Tested::Earlier => {
                        "Atoll was updated since the last test, so bots play it first."
                    }
                    Tested::Failed => "The last test found a problem, so bots play it again.",
                    _ => "Bots play it first.",
                };
                lines.push(format!("{first} If every check passes, it opens."));
            }
        }
        lines
    }

    fn notes(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.changes.room {
            lines.push(
                "This also changes the waiting room, so it can only open while nobody is in line."
                    .into(),
            );
        }
        if !self.changes.extras.is_empty() {
            let names: Vec<_> = self
                .changes
                .extras
                .iter()
                .map(|extra| extra.name.as_str())
                .collect();
            lines.push(format!("This also publishes: {}.", names.join(", ")));
        }
        if !self.changes.replaced.is_empty() {
            lines.push(format!(
                "This replaces changes made in Content: {}.",
                self.changes.replaced.join(", ")
            ));
        }
        let approved = self.order.draft.as_ref().is_some_and(Draft::approved);
        match self.missing {
            Some(PUBLISH) if approved => lines.push("You can’t publish content. This stops after the bot test, and someone who can goes on from there.".into()),
            Some(PUBLISH) => lines.push("You can’t publish content. Send this version for review in Content after the bot test, then someone who may publish can go on from here.".into()),
            Some(LAUNCH) => lines.push("You can’t manage servers. This stops after publishing, and someone who can opens it to players.".into()),
            _ => {}
        }
        lines
    }
}

/// The button's work before the dialog. Errors appear where the page shows
/// all of its errors.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Dialog {
    proposal: Signal<Option<Proposal>>,
    checking: Signal<bool>,
    pub open: Callback<(Goal, (u32, u32))>,
}

pub(super) fn use_dialog(template: Option<Template>, edit: Signal<Edit>) -> Dialog {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let mut proposal = use_signal(|| None);
    let mut checking = use_signal(|| false);
    let template = use_signal(|| template);
    let accounts = crate::staff::use_allowed("account.list");
    let installation = use_hook(crate::origin_client);
    let open = use_callback(move |(goal, players): (Goal, (u32, u32))| {
        let Some(template) = template.peek().clone() else {
            return;
        };
        if *checking.peek() || proposal.peek().is_some() || actions.busy() {
            return;
        }
        actions.clear();
        checking.set(true);
        let client = (session.client)();
        let directory = installation.clone().filter(|_| *accounts.peek());
        let edit = edit.peek().clone();
        spawn(async move {
            match propose(session, client, directory, goal, template, edit, players).await {
                Ok(next) => proposal.set(Some(next)),
                Err(error) => {
                    // The page may be older than the game.
                    if error.code == ErrorCode::Conflict {
                        let mut changed = actions.changed;
                        changed += 1;
                    }
                    actions.failed(session, error);
                }
            }
            checking.set(false);
        });
    });
    Dialog {
        proposal,
        checking,
        open,
    }
}

impl Dialog {
    /// The dialog has the rules of the click, so nobody may type meanwhile.
    pub(super) fn checking(self) -> bool {
        (self.checking)()
    }

    /// For the button: a word while the dialog is on its way.
    pub(super) fn pending(self) -> Option<String> {
        (self.checking)().then(|| "Checking".to_owned())
    }
}

#[component]
pub(super) fn UpdateDialog(chains: Chains, dialog: Dialog) -> Element {
    let session = use_context::<Session>();
    let mut proposal = dialog.proposal;
    let shown = proposal.read();
    let Some(next) = shown.as_ref() else {
        return rsx! {};
    };
    let (title, action) = match next.order.goal {
        Goal::Update => (format!("Update {} for players", next.order.name), "Update"),
        Goal::Open => (
            format!("Open {} to players", next.order.name),
            "Open to players",
        ),
    };
    if let Some(foreign) = &next.foreign {
        return rsx! {
            Modal { id:"game-update",title,kind:ModalKind::Confirmation,on_dismiss:move |()| proposal.set(None),
                actions:rsx! {
                    Button { id:"game-update-review",label:"Open in Content",variant:ButtonVariant::Primary,
                        href:foreign.review.clone(),shell_link:true }
                },
                div { class:"ui-stack", for line in foreign.sentences() { p { "{line}" } } }
            }
        };
    }
    let lines = &next.changes.lines;
    let more = lines.len().saturating_sub(SHOWN);
    rsx! {
        Modal { id:"game-update",title,kind:ModalKind::Confirmation,on_dismiss:move |()| proposal.set(None),
            actions:rsx! {
                Button { id:"game-update-confirm",label:action,variant:ButtonVariant::Game,
                    disabled:!session.connected(),on_press:move |()| {
                        let order = proposal.write().take().map(|next| next.order);
                        if let Some(order) = order { chains.start(order); }
                    } }
            },
            div { class:"ui-stack",
                for line in next.sentences() { p { "{line}" } }
                if !lines.is_empty() {
                    ul { class:"games-changes",
                        for line in lines.iter().take(SHOWN) { li { "{line}" } }
                    }
                }
                if more > 0 {
                    Details { label:"and {more} more",
                        ul { class:"games-changes",
                            for line in lines.iter().skip(SHOWN) { li { "{line}" } }
                        }
                    }
                }
                for line in next.notes() { p { "{line}" } }
                if !session.connected() { p { role:"alert","Reconnect before confirming." } }
            }
        }
    }
}

/// The head of the page while the chain runs, and for as long as its result
/// is still what the page shows.
pub(super) fn headline(
    run: Option<&Run>,
    unchanged: bool,
    game: &Game,
    chains: Option<Chains>,
) -> Option<Element> {
    let run = run?;
    let unchanged = unchanged && run.release().is_some_and(|release| game.serves(release));
    let mood = match run.step {
        Step::Stopped(_) => return None,
        Step::Done(_) if !unchanged => return None,
        Step::Done(_) => Mood::Good,
        _ => Mood::Attention,
    };
    let text = run.step.words(run.goal);
    let key = game.key.clone();
    Some(rsx! {
        span { role:"status",StateText { mood,text } }
        if let Some(chains) = chains.filter(|_| run.can_stop()) {
            " "
            Button { id:"game-update-stop",label:"Stop",variant:ButtonVariant::Link,
                on_press:move |()| chains.stop(&key) }
        }
    })
}

/// Why the chain ended before the players got the version.
#[component]
pub(super) fn Stopped(game: Game, chains: Chains) -> Element {
    let session = use_context::<Session>();
    let over = chains
        .get(&game.key)
        .is_some_and(|run| run.overtaken(&game));
    let finished = game.key.clone();
    use_effect(use_reactive((&over,), move |(over,)| {
        if over {
            chains.dismiss(&finished);
        }
    }));
    let Some(run) = chains.get(&game.key) else {
        return rsx! {};
    };
    let Step::Stopped(stop) = &run.step else {
        return rsx! {};
    };
    let (key, away) = (game.key.clone(), game.key.clone());
    if let Stop::Ask(question) = stop {
        let scope = Scope {
            network: session.scope().network,
            environment: crate::words::environment(
                question.plan.impact.changes["environment"]
                    .as_str()
                    .unwrap_or("dev"),
            )
            .to_string(),
            target: game.name.clone(),
        };
        return rsx! {
            crate::confirm::Confirm { key:"{question.plan.plan_id}",plan:question.plan.clone(),
                action:question.action,scope,sentences:question.lines.clone(),
                explained_warning:super::publication::WHOLE_DRAFT.to_owned(),
                connected:session.connected(),
                on_confirm:move |_| chains.agree(&key),on_cancel:move |()| chains.dismiss(&away) }
        };
    }
    let calm = matches!(stop, Stop::Sent | Stop::Halted | Stop::Missing(..));
    let failed = if let Stop::Problem(report) = stop {
        let author = report.suite == "author";
        report
            .levels
            .iter()
            .find(|level| !level.passed && !level.skipped())
            .map(|level| story::failure(&game.template, level, author))
            .or_else(|| {
                report
                    .limit
                    .as_ref()
                    .map(|limit| format!("The test reached its limit ({limit})."))
            })
    } else {
        None
    };
    rsx! {
        section { id:"game-stopped",class:if calm { "games-feedback" } else { "games-error" },
            role:if calm { "status" } else { "alert" },
            p { "{stop.words(run.goal)}" }
            if let Some(failed) = failed { p { "{failed}" } }
            if let Stop::Failed(error) = stop {
                if let Some(help) = error.guidance() { p { "{help}" } }
            }
            Button { id:"game-stopped-close",label:"Got it",variant:ButtonVariant::Link,
                on_press:move |()| chains.dismiss(&away) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::{changes::Extra, model::tests::open};

    fn proposal(goal: Goal, tested: Tested) -> Proposal {
        let mut game = open("five", "five");
        game.name = "Sky Steps".into();
        game.key = "sky_steps".into();
        Proposal {
            order: Order::new(goal, &game, None),
            changes: Changes::default(),
            tested,
            players: (1, 8),
            missing: None,
            foreign: None,
        }
    }

    #[test]
    fn the_changes_of_somebody_else_name_the_way_that_works() {
        let mut foreign = Foreign {
            author: Some("Mara".into()),
            token: false,
            review: String::new(),
        };
        assert_eq!(
            foreign.sentences()[0],
            "These changes were saved by Mara. Only Mara can go on, or send them for review in Content."
        );
        foreign.author = None;
        assert!(foreign.sentences()[0].contains("somebody else"));
        // The same person cannot continue what their own token saved.
        foreign.token = true;
        assert!(foreign.sentences()[0].contains("a program with a token"));
        assert!(foreign.sentences()[1].starts_with("After the approval"));
    }

    #[test]
    fn the_dialog_says_what_happens_in_whole_sentences() {
        let lines = |goal, tested| proposal(goal, tested).sentences();
        assert_eq!(
            lines(Goal::Update, Tested::Never),
            [
                "Bots play Sky Steps with your changes first. If every check passes, new rounds use them. Rounds in progress finish as they are."
            ]
        );
        assert_eq!(
            lines(Goal::Open, Tested::Passed),
            [
                "Players reach it with /play sky_steps or at play-sky-steps.localhost. The address only works on this computer.",
                "1 to 8 players per round."
            ]
        );
        assert!(!lines(Goal::Update, Tested::Passed)[0].contains("Bots play"));
        assert!(
            lines(Goal::Update, Tested::Failed)[0].starts_with("The last test found a problem")
        );
        assert!(lines(Goal::Update, Tested::Earlier)[0].contains("new rounds use this version"));
    }

    #[test]
    fn only_what_is_unusual_is_named() {
        let mut next = proposal(Goal::Update, Tested::Never);
        assert!(next.notes().is_empty());
        next.changes.extras = vec![Extra {
            id: "coin".into(),
            revision: Some(1),
            name: "Lucky coin".into(),
        }];
        next.changes.replaced = vec!["Red kit".into(), "Map".into()];
        next.missing = Some(PUBLISH);
        let notes = next.notes();
        next.changes.room = true;
        assert!(next.notes()[0].contains("while nobody is in line"));
        assert_eq!(notes[0], "This also publishes: Lucky coin.");
        assert_eq!(
            notes[1],
            "This replaces changes made in Content: Red kit, Map."
        );
        assert!(notes[2].starts_with("You can’t publish content."));
    }

    #[test]
    fn the_steps_leave_out_what_is_done() {
        let mut game = open("six", "five");
        game.releasable = true;
        assert_eq!(steps(&game, false), [LAUNCH]);
        game.draft_id = Some("draft".into());
        assert_eq!(steps(&game, false), [PUBLISH, LAUNCH]);
        game.releasable = false;
        assert_eq!(steps(&game, false), [TEST, PUBLISH, LAUNCH]);
        assert_eq!(steps(&game, true), [SAVE, TEST, PUBLISH, LAUNCH]);
    }
}
