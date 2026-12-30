//! Plain-text evidence and staff decisions. The owner supplies authorized data
//! and checks the scope and case revision again before applying a request.

use crate::{
    AlertDialog, Button, ButtonVariant, Card, Choice, Glyph, Icon, NumberField, RadioGroup,
    ReadState, Scope, Select, Skeleton, Status, StatusPill, Tag, TagTone, TextArea, Timeline,
    TimelineEvent,
};
use dioxus::prelude::*;
use std::time::Duration;

/// An authorized excerpt in reading order. Preserve whitespace in each part.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReportEvidence {
    /// Earlier lines, if available.
    pub before: String,
    /// The complete reported message, separate from the surrounding context.
    pub reported: String,
    /// Later lines, if available.
    pub after: String,
}

/// A report count is context for review. It never initiates a sanction.
/// Use `ReadState::Empty` for expired or unavailable evidence.
#[component]
pub fn ReportCard(
    player: String,
    reason: String,
    reporters: usize,
    evidence: ReadState<ReportEvidence>,
) -> Element {
    let noun = if reporters == 1 {
        "reporter"
    } else {
        "reporters"
    };
    let last_updated = match &evidence {
        ReadState::Stale { last_updated, .. } => Some(last_updated.clone()),
        _ => None,
    };
    rsx! {
        Card {
            title: player, last_updated,
            tag: rsx! { Tag { label: "Reported player", tone: TagTone::Amber } },
            action: rsx! { span { class: "ui-row ui-caption", Icon { glyph: Glyph::Players } "{reporters} {noun}" } },
            div { class: "ui-stack ui-report",
                p { "{reason}" }
                match evidence {
                    ReadState::Loading => rsx! {
                        p { class: "ui-loading", role: "status", "Loading evidence…" }
                        div { aria_busy: "true", Skeleton {} }
                    },
                    ReadState::Failed { message } => rsx! { p { role: "alert", "{message}" } },
                    ReadState::Ready(data) | ReadState::Stale { data, .. } if !data.reported.is_empty() => rsx! {
                        figure { class: "ui-report-excerpt",
                            figcaption { class: "ui-caption", "Chat excerpt" }
                            if !data.before.is_empty() { p { dir: "auto", "{data.before}" } }
                            mark {
                                span { "Reported message" }
                                bdi { "{data.reported}" }
                            }
                            if !data.after.is_empty() { p { dir: "auto", "{data.after}" } }
                        }
                    },
                    _ => rsx! { p { class: "ui-caption", "Evidence unavailable" } },
                }
            }
        }
    }
}

/// A case event's role in the review process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaseStage {
    /// One or more reports received.
    Report,
    /// Assignment or staff review.
    Review,
    /// A decision or sanction.
    Action,
    /// An appeal or its outcome.
    Appeal,
}

/// An authorized entry in the case history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaseEvent {
    /// Stable event identifier within the case.
    pub id: String,
    /// Determines the heading and accompanying glyph.
    pub stage: CaseStage,
    /// Formatted timestamp including time zone.
    pub stamp: String,
    /// Plain-text summary, redacted for this viewer.
    pub detail: String,
}

impl From<CaseEvent> for TimelineEvent {
    fn from(entry: CaseEvent) -> Self {
        let (title, icon) = match entry.stage {
            CaseStage::Report => ("Report", Glyph::Warning),
            CaseStage::Review => ("Review", Glyph::Search),
            CaseStage::Action => ("Action", Glyph::Shield),
            CaseStage::Appeal => ("Appeal", Glyph::Chat),
        };
        Self {
            id: entry.id,
            title: title.into(),
            subtitle: None,
            stamp: Some(entry.stamp),
            detail: entry.detail,
            icon: Some(icon),
            action: None,
        }
    }
}

/// Render events in the owner's revision order, preserving stale and retry states.
#[component]
pub fn CaseTimeline(
    label: String,
    events: ReadState<Vec<CaseEvent>>,
    #[props(default)] stacked: bool,
    on_retry: Option<EventHandler<()>>,
) -> Element {
    let convert = |entries: Vec<CaseEvent>| entries.into_iter().map(TimelineEvent::from).collect();
    let events = match events {
        ReadState::Loading => ReadState::Loading,
        ReadState::Empty => ReadState::Empty,
        ReadState::Ready(data) => ReadState::Ready(convert(data)),
        ReadState::Stale { data, last_updated } => ReadState::Stale {
            data: convert(data),
            last_updated,
        },
        ReadState::Failed { message } => ReadState::Failed { message },
    };
    rsx! { Timeline { label, events, stacked, on_retry } }
}

/// Compact elapsed or remaining time. Round a positive partial second up so
/// an active restriction never appears to have expired.
pub fn format_sanction_duration(duration: Duration) -> String {
    let seconds = duration
        .as_secs()
        .saturating_add(u64::from(duration.subsec_nanos() != 0));
    if seconds == 0 {
        return "0s".into();
    }
    [
        (seconds / 86_400, "d"),
        (seconds / 3_600 % 24, "h"),
        (seconds / 60 % 60, "m"),
        (seconds % 60, "s"),
    ]
    .into_iter()
    .filter(|(amount, _)| *amount != 0)
    .map(|(amount, unit)| format!("{amount}{unit}"))
    .collect::<Vec<_>>()
    .join(" ")
}

/// Staff actions available for an individual player.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SanctionKind {
    /// Send a warning.
    #[default]
    Warn,
    /// Restrict chat.
    Mute,
    /// Disconnect the current session.
    Kick,
    /// Prevent admission. Requires an additional confirmation.
    Ban,
}

impl SanctionKind {
    fn label(self) -> &'static str {
        match self {
            Self::Warn => "Warn",
            Self::Mute => "Mute",
            Self::Kick => "Kick",
            Self::Ban => "Ban",
        }
    }

    fn timed(self) -> bool {
        matches!(self, Self::Mute | Self::Ban)
    }
}

/// Passive summary. For a mute or ban, omit `remaining` only for permanent
/// restrictions. The owner updates the clock. Zero means expired.
#[component]
pub fn SanctionBadge(
    kind: SanctionKind,
    remaining: Option<Duration>,
    #[props(default)] revoked: bool,
) -> Element {
    let name = kind.label();
    let (status, label) = if revoked {
        (Status::Offline, format!("{name} · Revoked"))
    } else if !kind.timed() {
        (Status::Saved, format!("{name} · Issued"))
    } else {
        match remaining {
            Some(left) if left.is_zero() => (Status::Offline, format!("{name} · Expired")),
            Some(left) => (
                Status::Blocked,
                format!("{name} · {} left", format_sanction_duration(left)),
            ),
            None => (Status::Blocked, format!("{name} · Permanent")),
        }
    };
    rsx! { StatusPill { status, label } }
}

/// Duration selection for a mute or ban.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SanctionDuration {
    /// Fifteen minutes.
    QuarterHour,
    /// One hour.
    #[default]
    Hour,
    /// Twenty-four hours.
    Day,
    /// The number of whole minutes in the draft.
    Custom,
    /// Offered only when the owner grants this option.
    Permanent,
}

impl SanctionDuration {
    const OPTIONS: [(Self, &'static str, &'static str); 5] = [
        (Self::QuarterHour, "15m", "15 minutes"),
        (Self::Hour, "1h", "1 hour"),
        (Self::Day, "1d", "1 day"),
        (Self::Custom, "custom", "Custom"),
        (Self::Permanent, "permanent", "Permanent"),
    ];
}

/// Caller-owned draft. Keep one per case and scope and feed edits back to the bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModerationDraft {
    /// Selected action.
    pub kind: SanctionKind,
    /// Selected duration for a mute or ban.
    pub duration: SanctionDuration,
    /// Editable whole-minute string, retained when switching presets.
    pub custom_minutes: String,
    /// Stable ID of the selected reason template.
    pub reason_id: String,
    /// Required internal note.
    pub note: String,
}

/// A validated UI intent. The server still checks permissions, policy and revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModerationRequest {
    /// Network, environment and player reviewed by staff.
    pub scope: Scope,
    /// Requested staff action.
    pub kind: SanctionKind,
    /// Absent for warnings, kicks and explicitly permanent restrictions.
    pub duration: Option<Duration>,
    /// Stable reason template ID.
    pub reason_id: String,
    /// Reason text displayed at review time.
    pub reason: String,
    /// Staff-only note.
    pub note: String,
}

impl ModerationDraft {
    fn minutes(&self) -> Option<i32> {
        self.custom_minutes.parse::<i32>().ok().filter(|n| *n > 0)
    }

    fn request(
        &self,
        scope: &Scope,
        actions: &[SanctionKind],
        reasons: &[Choice],
        allow_permanent: bool,
    ) -> Option<ModerationRequest> {
        if self.note.trim().is_empty() || !actions.contains(&self.kind) || self.reason_id.is_empty()
        {
            return None;
        }
        let reason = reasons
            .iter()
            .find(|r| r.id == self.reason_id && !r.disabled)?;
        let duration = if self.kind.timed() {
            match self.duration {
                SanctionDuration::QuarterHour => Some(Duration::from_secs(900)),
                SanctionDuration::Hour => Some(Duration::from_secs(3_600)),
                SanctionDuration::Day => Some(Duration::from_secs(86_400)),
                SanctionDuration::Custom => Some(Duration::from_secs(self.minutes()? as u64 * 60)),
                SanctionDuration::Permanent if allow_permanent => None,
                SanctionDuration::Permanent => return None,
            }
        } else {
            None
        };
        Some(ModerationRequest {
            scope: scope.clone(),
            kind: self.kind,
            duration,
            reason_id: reason.id.clone(),
            reason: reason.label.clone(),
            note: self.note.clone(),
        })
    }
}

#[component]
fn BanReview(
    id: String,
    request: ModerationRequest,
    blocked: bool,
    on_cancel: EventHandler<()>,
    on_confirm: EventHandler<()>,
) -> Element {
    let term = request.duration.map_or_else(
        || "permanently".into(),
        |d| format!("for {}", format_sanction_duration(d)),
    );
    let scope = request.scope;
    let description = if blocked {
        "This decision is no longer available. Cancel and check the current case.".to_owned()
    } else {
        format!(
            "{} · {}. {}. The player will be disconnected and banned {term}.",
            scope.network, scope.environment, request.reason
        )
    };
    rsx! {
        AlertDialog { id, title: "Ban {scope.target}?", description, disabled: blocked,
            action: "Confirm ban", on_cancel, on_action: on_confirm }
    }
}

/// Controlled action editor. Pass only authorized actions and reason choices.
/// The owner applies requests, reports failures and holds `pending` during a write.
/// A ban freezes the reviewed scope and draft until confirmation or cancellation.
#[component]
pub fn ModerationActionBar(
    id: String,
    scope: Scope,
    actions: Vec<SanctionKind>,
    mut reasons: Vec<Choice>,
    draft: ModerationDraft,
    on_edit: EventHandler<ModerationDraft>,
    on_action: EventHandler<ModerationRequest>,
    #[props(default)] allow_permanent: bool,
    #[props(default)] pending: bool,
    disabled_reason: Option<String>,
    error: Option<String>,
) -> Element {
    let mut review = use_signal(|| None::<ModerationRequest>);
    let request = draft.request(&scope, &actions, &reasons, allow_permanent);
    let unavailable = disabled_reason.or_else(|| {
        (actions.is_empty() || !reasons.iter().any(|r| !r.disabled && !r.id.is_empty()))
            .then(|| "No moderation actions or reasons are available.".to_owned())
    });
    let locked = pending || unavailable.is_some();
    let disabled = locked || request.is_none();
    let kind = draft.kind;
    let submit = if kind == SanctionKind::Ban {
        "Review ban"
    } else {
        kind.label()
    };
    let action_unavailable = !locked && !actions.contains(&kind);
    let reason_id = reasons
        .iter()
        .find(|r| !r.disabled && r.id == draft.reason_id)
        .map(|r| r.id.clone())
        .unwrap_or_default();
    reasons.insert(
        0,
        Choice {
            id: String::new(),
            label: "Choose a reason".into(),
            disabled: true,
        },
    );
    let duration_choices = SanctionDuration::OPTIONS
        .into_iter()
        .filter(|(term, ..)| allow_permanent || *term != SanctionDuration::Permanent)
        .collect::<Vec<_>>();
    let duration_id = duration_choices
        .iter()
        .find(|(term, ..)| *term == draft.duration)
        .map(|(_, id, _)| *id);
    let mut duration_options = duration_choices
        .iter()
        .map(|(_, key, name)| Choice::new(*key, *name))
        .collect::<Vec<_>>();
    if duration_id.is_none() {
        duration_options.insert(
            0,
            Choice {
                id: String::new(),
                label: "Choose a duration".into(),
                disabled: true,
            },
        );
    }
    let invalid_custom = draft.duration == SanctionDuration::Custom && draft.minutes().is_none();
    let blocked_review = locked || request != *review.read();
    let choices = actions
        .iter()
        .map(|k| Choice::new(k.label(), k.label()))
        .collect::<Vec<_>>();
    let reason_draft = draft.clone();
    let kind_draft = draft.clone();
    let duration_draft = draft.clone();
    let custom_draft = draft.clone();
    rsx! {
        Card { title: "Moderate {scope.target}",
            div { class: "ui-stack ui-moderation", role: "group", aria_label: "Moderate {scope.target}",
                p { class: "ui-caption", "{scope.network} · {scope.environment}" }
                RadioGroup { id: "{id}-kind", label: "Action", value: kind.label(), options: choices,
                    disabled: locked, required: true,
                    error: action_unavailable.then(|| "Choose an available action.".to_owned()),
                    on_select: move |value| {
                        if let Some(selected) = actions.iter().find(|k| k.label() == value) {
                            on_edit.call(ModerationDraft { kind: *selected, duration: SanctionDuration::default(), ..kind_draft.clone() });
                        }
                    },
                }
                div { class: "ui-moderation-fields",
                    Select { id: "{id}-reason", label: "Reason", required: true, disabled: locked,
                        options: reasons, value: reason_id,
                        on_select: move |reason_id| on_edit.call(ModerationDraft { reason_id, ..reason_draft.clone() }),
                    }
                    if kind.timed() {
                        Select { id: "{id}-term", label: "Duration", required: true, disabled: locked,
                            value: duration_id.unwrap_or_default(),
                            options: duration_options,
                            error: duration_id.is_none().then(|| "Choose a permitted duration.".to_owned()),
                            on_select: move |value| {
                                if let Some((duration, ..)) = duration_choices.iter().find(|(_, key, _)| *key == value) {
                                    on_edit.call(ModerationDraft { duration: *duration, ..duration_draft.clone() });
                                }
                            },
                        }
                        if draft.duration == SanctionDuration::Custom {
                            NumberField { id: "{id}-minutes", label: "Minutes", required: true, min: 1,
                                disabled: locked, value: draft.custom_minutes.clone(),
                                error: invalid_custom.then(|| "Enter a positive whole number of minutes.".to_owned()),
                                on_edit: move |custom_minutes| on_edit.call(ModerationDraft { custom_minutes, ..custom_draft.clone() }),
                            }
                        }
                    }
                }
                TextArea { id: "{id}-note", label: "Staff note", value: draft.note.clone(),
                    placeholder: "Explain the decision for the next reviewer.", rows: 2,
                    required: true, disabled: locked, counter: false,
                    error: (!draft.note.is_empty() && draft.note.trim().is_empty()).then(|| "Enter a note with at least one visible character.".to_owned()),
                    on_edit: move |note| on_edit.call(ModerationDraft { note, ..draft.clone() }),
                }
                if let Some(message) = error { p { class: "ui-moderation-error", role: "alert", "{message}" } }
                if let Some(message) = &unavailable { p { id: "{id}-blocked", "{message}" } }
                div { class: "ui-row ui-moderation-submit",
                    Button { label: submit, variant: ButtonVariant::Destructive,
                        disabled: disabled && !pending, pending: pending.then(|| "Applying action".to_owned()),
                        described_by: unavailable.is_some().then(|| format!("{id}-blocked")),
                        on_press: move |_| {
                            if !disabled && let Some(request) = request.clone() {
                                if request.kind == SanctionKind::Ban {
                                    review.set(Some(request));
                                } else {
                                    on_action.call(request);
                                }
                            }
                        },
                    }
                }
            }
        }
        if let Some(snapshot) = review() {
            BanReview { id: "{id}-confirm", request: snapshot, blocked: blocked_review,
                on_cancel: move |_| review.set(None),
                on_confirm: move |_| {
                    if !blocked_review && let Some(confirmed) = review.take() {
                        on_action.call(confirmed);
                    }
                },
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-report-excerpt { background:var(--canvas-band); padding:var(--space-4); display:grid; gap:var(--space-2); grid-template-columns:minmax(0,1fr) }
.ui-report-excerpt :is(p,bdi) { white-space:pre-wrap; overflow-wrap:anywhere }
.ui-report-excerpt p { color:var(--muted) }
.ui-report-excerpt mark { display:grid; gap:var(--space-1); color:var(--danger); background:var(--danger-soft);
    padding:var(--space-3); border-inline-start:var(--stroke-strong) solid currentColor }
.ui-report-excerpt mark span { font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:none }
.ui-moderation .ui-radio-group { display:flex; flex-wrap:wrap; column-gap:var(--space-4) }
.ui-moderation-fields { display:grid; gap:var(--space-3); grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr)); align-items:start }
.ui-moderation-submit { justify-content:flex-end; padding-block-start:var(--space-4); border-block-start:var(--stroke-hairline) solid var(--border) }
.ui-moderation-error { color:var(--danger) }
"#;

#[cfg(feature = "gallery")]
#[component]
pub(super) fn ModerationGallery() -> Element {
    use SanctionDuration::{Custom, Day, Hour, Permanent, QuarterHour};
    use SanctionKind::{Ban, Kick, Mute, Warn};

    let scope = Scope {
        network: "Driftwood".into(),
        environment: "Preview".into(),
        target: "LanternFish".into(),
    };
    let actions = vec![Warn, Mute, Kick, Ban];
    let reasons = vec![
        Choice::new("spam", "Repeated messages"),
        Choice::new("ads", "Advertising"),
    ];
    let excerpt = ReportEvidence {
        before: "Tidepool   Where does the ferry leave from?".into(),
        reported: "LanternFish   Free tokens! Free tokens! Free tokens!".into(),
        after: "Anchor   Please stop posting that.".into(),
    };
    let events = [
        (
            CaseStage::Report,
            "Three players flagged the same message in Harbor chat.",
        ),
        (
            CaseStage::Review,
            "A moderator checked the surrounding messages.",
        ),
        (
            CaseStage::Action,
            "The player received a 15-minute chat mute.",
        ),
        (
            CaseStage::Appeal,
            "A second reviewer requested the full conversation.",
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (stage, detail))| CaseEvent {
        id: format!("case-event-{i}"),
        stage,
        stamp: format!("16:{:02} UTC", i * 4),
        detail: detail.into(),
    })
    .collect::<Vec<_>>();
    rsx! {
        div { class: "ui-stack",
            h3 { "Player reports" }
            div { class: "gallery-pair",
                ReportCard { player: "LanternFish", reporters: 3, reason: "Repeated messages in Harbor chat",
                    evidence: ReadState::Ready(excerpt.clone()) }
                div { class: "ui-preview-hover",
                    ReportCard { player: "LanternFish", reporters: 1, reason: "Advertising",
                        evidence: ReadState::Stale { data: excerpt, last_updated: "16:04 UTC".into() } }
                }
                ReportCard { player: "Rockpool", reporters: 1, reason: "Blocked the dock", evidence: ReadState::Empty }
                ReportCard { player: "Skiff", reporters: 2, reason: "Unwanted invitations", evidence: ReadState::Loading }
                ReportCard { player: "Sandbar", reporters: 1, reason: "Repeated messages",
                    evidence: ReadState::Failed { message: "Could not load the excerpt. Reopen the case to retry.".into() } }
            }
            h3 { "Staff actions" }
            div { class: "gallery-pair",
                for (id, label, class, kind, duration) in [
                    ("start", "New decision", "", Warn, Hour),
                    ("hover", "Hover", "ui-preview-hover", Kick, Hour),
                    ("focus", "Keyboard focus", "ui-preview-focus", Mute, Custom),
                    ("press", "Pressed", "ui-preview-press", Ban, Day),
                    ("pending", "Pending", "", Mute, QuarterHour),
                    ("locked", "Disabled", "", Ban, Permanent),
                    ("error", "Retry", "", Mute, Hour),
                ] {
                    div { class: "ui-stack {class}",
                        p { class: "ui-caption", "{label}" }
                        ModerationActionBar {
                            id: "comm-mod-{id}", scope: scope.clone(), actions: actions.clone(), reasons: reasons.clone(),
                            draft: if id == "start" { ModerationDraft::default() } else { ModerationDraft {
                                kind, duration, reason_id: "spam".into(), custom_minutes: "45".into(),
                                note: "The messages continued after a warning.".into(),
                            } },
                            allow_permanent: id == "locked", pending: id == "pending",
                            disabled_reason: (id == "locked").then(|| "Reconnect before reviewing this decision.".to_owned()),
                            error: (id == "error").then(|| "The case changed. Check its history before retrying.".to_owned()),
                            on_edit: |_| {}, on_action: |_| {},
                        }
                    }
                }
                div { class: "ui-stack",
                    p { class: "ui-caption", "Ban confirmation" }
                    BanReview { id: "comm-mod-confirm",
                        request: ModerationRequest { scope, kind: Ban, duration: Some(Duration::from_secs(86_400)),
                            reason_id: "spam".into(), reason: "repeated messages".into(), note: "Reviewed.".into() },
                        blocked: false, on_cancel: |_| {}, on_confirm: |_| {},
                    }
                }
            }
            h3 { "Sanctions" }
            div { class: "ui-row",
                SanctionBadge { kind: Warn }
                SanctionBadge { kind: Kick }
                SanctionBadge { kind: Mute, remaining: Duration::from_secs(762) }
                SanctionBadge { kind: Ban, remaining: Duration::from_secs(93_600) }
                SanctionBadge { kind: Ban }
                SanctionBadge { kind: Mute, remaining: Duration::ZERO }
                SanctionBadge { kind: Ban, revoked: true }
            }
            h3 { "Case history" }
            CaseTimeline { label: "Harbor chat", events: ReadState::Ready(events.clone()) }
            div { class: "gallery-pair",
                CaseTimeline { label: "Last recorded report", stacked: true,
                    events: ReadState::Stale { data: events.into_iter().take(1).collect(), last_updated: "16:01 UTC".into() } }
                div { class: "ui-stack",
                    CaseTimeline { label: "New case", events: ReadState::Empty }
                    CaseTimeline { label: "Opening case", events: ReadState::Loading }
                    CaseTimeline { label: "Unavailable history", events: ReadState::Failed { message: "Case history is unavailable.".into() },
                        on_retry: |_| {} }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        Scope {
            network: "Reef".into(),
            environment: "Preview".into(),
            target: "Gull".into(),
        }
    }

    #[test]
    fn duration_keeps_each_nonzero_unit_and_rounds_up_partial_seconds() {
        for (seconds, expected) in [
            (0, "0s"),
            (59, "59s"),
            (60, "1m"),
            (3_600, "1h"),
            (3_601, "1h 1s"),
            (86_400, "1d"),
            (183_845, "2d 3h 4m 5s"),
        ] {
            assert_eq!(
                format_sanction_duration(Duration::from_secs(seconds)),
                expected
            );
        }
        assert_eq!(format_sanction_duration(Duration::from_millis(1)), "1s");
        assert_eq!(
            format_sanction_duration(Duration::from_millis(59_500)),
            "1m"
        );
    }

    #[test]
    fn decision_requires_a_note_current_choices_and_a_valid_term() {
        let actions = [SanctionKind::Ban, SanctionKind::Kick];
        let reasons = [Choice::new("spam", "Repeated messages")];
        let mut draft = ModerationDraft {
            kind: SanctionKind::Ban,
            reason_id: "spam".into(),
            note: "Checked.".into(),
            duration: SanctionDuration::Custom,
            custom_minutes: "22".into(),
        };
        let request = |draft: &ModerationDraft| draft.request(&scope(), &actions, &reasons, false);
        assert_eq!(
            request(&draft).and_then(|r| r.duration),
            Some(Duration::from_secs(1320))
        );
        assert!(draft.request(&scope(), &[], &reasons, false).is_none());
        assert!(draft.request(&scope(), &actions, &[], false).is_none());
        for invalid in ["", "0", "-1", "3.5", "999999999999"] {
            draft.custom_minutes = invalid.into();
            assert!(request(&draft).is_none());
        }
        draft.duration = SanctionDuration::Permanent;
        assert!(request(&draft).is_none());
        assert!(
            draft
                .request(&scope(), &actions, &reasons, true)
                .is_some_and(|r| r.duration.is_none())
        );
        draft.kind = SanctionKind::Kick;
        assert!(request(&draft).is_some_and(|r| r.duration.is_none()));
        draft.note = "  \n".into();
        assert!(request(&draft).is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn evidence_is_plain_text_and_revocation_supersedes_time() {
        let html = crate::comms::render(|| {
            rsx! {
                ReportCard { player: "Gull", reason: "Advertising", reporters: 1,
                    evidence: ReadState::Ready(ReportEvidence { reported: "<script>hi</script>".into(), ..Default::default() }) }
                SanctionBadge { kind: SanctionKind::Ban, remaining: Duration::from_secs(40), revoked: true }
                CaseTimeline { label: "Harbor case", events: ReadState::Ready(vec![CaseEvent {
                    id: "1".into(), stage: CaseStage::Appeal, stamp: "12:00 UTC".into(), detail: "Received.".into()
                }]) }
            }
        });
        for part in [
            "ui-report-excerpt",
            "<mark>",
            "Reported message",
            "&#60;script",
            "1 reporter",
            "Ban · Revoked",
            "ui-timeline-list",
            "aria-label=\"Harbor case\"",
            "Appeal",
        ] {
            assert!(html.contains(part), "missing {part} in {html}");
        }
        assert!(!html.contains("<script>") && !html.contains("40s"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn ban_has_a_separate_destructive_confirmation_and_labelled_fields() {
        let html = crate::comms::render(|| {
            rsx! {
                ModerationActionBar { id: "staff", scope: scope(), actions: vec![SanctionKind::Ban],
                    reasons: vec![Choice::new("spam", "Repeated messages")],
                    draft: ModerationDraft { kind: SanctionKind::Ban, note: "Reviewed.".into(),
                        reason_id: "spam".into(), ..Default::default() },
                    on_edit: |_| {}, on_action: |_| {} }
            }
        });
        for part in [
            "role=\"radiogroup\"",
            "for=\"staff-term\"",
            "for=\"staff-reason\"",
            "for=\"staff-note\"",
            "required",
            "Review ban",
            "data-variant=\"destructive\"",
        ] {
            assert!(html.contains(part), "missing {part} in {html}");
        }
        assert!(!html.contains("Confirm ban"));
        let confirm = crate::comms::render(|| {
            rsx! {
                BanReview { id: "review", blocked: false, on_cancel: |_| {}, on_confirm: |_| {},
                    request: ModerationRequest { scope: scope(), kind: SanctionKind::Ban,
                        duration: Some(Duration::from_secs(3_600)), reason_id: "spam".into(),
                        reason: "repeated messages".into(), note: "Reviewed.".into() },
                }
            }
        });
        for part in [
            "role=\"alertdialog\"",
            "aria-describedby=\"review-description\"",
            "Ban Gull?",
            "for 1h",
            "Confirm ban",
        ] {
            assert!(confirm.contains(part), "missing {part} in {confirm}");
        }
    }
}
