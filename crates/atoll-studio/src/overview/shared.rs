//! One set of readings feeds Home and the number beside it in the menu.
//! Home keeps every reading fresh. Other pages read only what can need
//! somebody, once a minute, and never open a player's message.

use atoll_types::{NetworkId, Timestamp};
use dioxus::prelude::*;

use super::{
    data::{self, Access, Facts},
    model::Home,
    steps,
};
use crate::{live, workspace::Session};

#[derive(Clone, Copy)]
pub(crate) struct Readings {
    pub(super) facts: Signal<Facts>,
    pub(super) setup: Signal<Option<NetworkId>>,
    pub(super) closed: Signal<bool>,
    pub(super) attempt: Signal<u64>,
    count: Signal<Option<usize>>,
}

impl Readings {
    pub(crate) fn provide() -> Self {
        use_context_provider(|| Self {
            facts: Signal::new(Facts::default()),
            setup: Signal::new(None),
            closed: Signal::new(true),
            attempt: Signal::new(0),
            count: Signal::new(None),
        })
    }

    /// If this session may see the backups of the installation. The list of
    /// operations for one network cannot tell.
    pub(crate) fn backups(self) -> bool {
        self.facts.read().backup.is_some()
    }

    /// Unknown until the first answer, so the number never starts too low.
    pub(crate) fn needs(self) -> u64 {
        (self.count)().unwrap_or_default() as u64
    }
}

/// Runs beside the page. A change of grants drops the readings and every
/// request that was still under way.
#[component]
pub(crate) fn HomeReadings(on_home: bool) -> Element {
    let session = use_context::<Session>();
    let access = use_memo(move || Access::new(&session.catalog.read()))();
    // Leaving Home also cancels both outstanding private reads before
    // either can fill the workspace with a late message or report.
    let key = format!("{:?}/{access:?}/{on_home}", session.network);
    rsx! { for key in [key] { Reader { key: "{key}", access: access.clone(), on_home } } }
}

#[component]
fn Reader(access: Access, on_home: bool) -> Element {
    let session = use_context::<Session>();
    let Readings {
        mut facts,
        mut setup,
        mut closed,
        attempt,
        mut count,
    } = use_context();
    let installation = use_hook(crate::origin_client);
    use_drop(move || {
        if on_home && let Ok(mut data) = facts.try_write() {
            data.leave_home();
        }
    });
    let mut fresh = use_signal(|| !facts.peek().counted);
    let reads = access.clone();
    let origin = installation.clone();
    let mut refresh = use_future(move || {
        let access = reads.clone();
        let installation = origin.clone();
        async move {
            if std::mem::take(&mut *fresh.write()) {
                facts.set(Facts::default());
                count.set(None);
                let invited = session
                    .network
                    .filter(|&id| steps::eligible(id, &access, Timestamp::now()));
                setup.set(invited);
                closed.set(invited.is_none());
            } else if !on_home {
                live::wait(data::ELSEWHERE_MS).await;
            }
            for pass in
                std::iter::once(data::Pass::Initial).chain(data::BACKGROUND.into_iter().cycle())
            {
                live::wait_until_visible().await;
                let whole = on_home;
                let detail = data::Depth {
                    whole,
                    steps: whole && !*closed.peek(),
                };
                if data::refresh(session, installation.clone(), &access, facts, detail, pass)
                    .await
                    .is_err()
                {
                    session.expired.call(());
                    return;
                }
                live::wait(if whole {
                    data::INTERVAL_MS
                } else {
                    data::ELSEWHERE_MS
                })
                .await;
            }
        }
    });
    let mut seen = use_signal(|| *attempt.peek());
    use_effect(move || {
        let now = attempt();
        if *seen.peek() != now {
            seen.set(now);
            refresh.restart();
        }
    });
    // An answer given anywhere in Studio changes the number at once.
    let inbox = crate::support::use_inbox_version();
    let reads = access.clone();
    let first = use_signal(|| true);
    use_resource(move || {
        let _ = inbox.read();
        let skip = std::mem::take(&mut *first.write_unchecked());
        let access = reads.clone();
        async move {
            if skip || !facts.peek().counted {
                return;
            }
            let detail = data::Depth {
                whole: on_home,
                steps: false,
            };
            let _ = data::refresh(session, None, &access, facts, detail, data::Pass::Inbox).await;
        }
    });

    let current = {
        let facts = facts.read();
        facts.counted.then(|| {
            Home::new(
                &facts,
                &access,
                session.network,
                session.live.read().join.as_ref(),
                Timestamp::now(),
            )
            .needs
            .len()
                + if on_home {
                    0
                } else {
                    facts.waiting_count.unwrap_or_default() + facts.report_count.unwrap_or_default()
                }
        })
    };
    use_effect(use_reactive((&current,), move |(current,)| {
        if *count.peek() != current {
            count.set(current);
        }
    }));
    rsx! {}
}
