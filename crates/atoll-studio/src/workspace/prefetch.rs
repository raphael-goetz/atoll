//! One workspace owns navigation interest so dropping the source card
//! cannot cancel a request already shared with the destination.
use std::time::Duration;

use atoll_types::Timestamp;
use atoll_ui::{Intent, ShellPrefetch};
use dioxus::{dioxus_core::Task, prelude::*};

use super::Session;
use crate::{Route, insights, live, overview::Readings};

/// Keep a long keyboard traversal or repeated passes over the menu from
/// spending the account's request allowance on speculative work.
#[derive(Default)]
struct Interests(Vec<(Timestamp, String)>);

impl Interests {
    fn admit(&mut self, now: Timestamp, path: String) -> bool {
        self.0.retain(|(at, _)| {
            now.duration_since(*at)
                .is_some_and(|age| age.as_secs() < 60)
        });
        if self.0.len() >= 12
            || self.0.iter().any(|(at, previous)| {
                now.duration_since(*at).is_some_and(|age| {
                    age < Duration::from_millis(350)
                        || (previous == &path && age < Duration::from_secs(5))
                })
            })
        {
            return false;
        }
        self.0.push((now, path));
        true
    }
}

#[cfg(target_arch = "wasm32")]
fn saving_data() -> bool {
    let Some(window) = web_sys::window() else {
        return true;
    };
    js_sys::Reflect::get(&window.navigator(), &"connection".into())
        .and_then(|connection| js_sys::Reflect::get(&connection, &"saveData".into()))
        .ok()
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
        || live::hidden()
}

#[cfg(not(target_arch = "wasm32"))]
fn saving_data() -> bool {
    false
}

pub(super) fn use_prefetch(session: Session, readings: Readings) {
    let nav = use_navigator();
    let location = router();
    let filters = use_context::<insights::Filters>();
    let mut hover = use_hook(|| CopyValue::new(None::<Task>));
    let mut interests = use_hook(|| CopyValue::new(Interests::default()));
    let start = use_callback(move |path: String| {
        if path == location.full_route_string()
            || saving_data()
            || session.live.peek().throttled
            || !session.connected()
        {
            return;
        }
        let (Ok(route), Some(network)) = (path.parse::<Route>(), session.network) else {
            return;
        };
        if route.network().ok().flatten() != Some(network) {
            return;
        }
        if !interests.write().admit(Timestamp::now(), path) {
            return;
        }
        spawn(async move {
            match route {
                Route::Overview { .. } => readings.prefetch(),
                Route::Games { game, .. } => crate::games::prefetch(session, game).await,
                Route::Game { game_key, tab, .. }
                    if !matches!(tab.as_deref(), Some("rules" | "versions")) =>
                {
                    crate::games::prefetch(session, Some(game_key.to_string())).await
                }
                Route::Groups { .. } => crate::instances::prefetch(session, network).await,
                Route::Group { group, .. } | Route::Instance { group, .. } => {
                    if let Ok(id) = group.to_string().parse() {
                        crate::instances::prefetch_group(session, network, id).await;
                    }
                }
                Route::Machines { .. } => crate::machines::prefetch(session, network).await,
                Route::Maps { .. } => crate::maps::prefetch(session, false).await,
                Route::MapViewer { .. } => crate::maps::prefetch(session, true).await,
                Route::Players { .. } | Route::PlayerStats { .. } | Route::Chat { .. } => {
                    crate::staff::prefetch(session).await
                }
                Route::Support { .. } | Route::Reports { .. } => {
                    crate::support::prefetch(session).await
                }
                Route::Kraken {
                    environment,
                    screen,
                    ..
                } => {
                    let library = matches!(screen.as_deref(), None | Some("explorer" | "kind"));
                    crate::kraken::prefetch(session, network, nav, environment, library).await;
                }
                Route::Insights { .. } => insights::prefetch(session, filters).await,
                Route::Settings { .. } => crate::integrations::settings::prefetch(session).await,
                _ => {}
            }
        });
    });
    let prepare = use_callback(move |(href, intent): (String, Intent)| {
        if let Some(task) = hover.write().take() {
            task.cancel();
        }
        match intent {
            Intent::Leave => {}
            Intent::Direct => start.call(href),
            Intent::Hover => hover.set(Some(spawn(async move {
                live::wait(80).await;
                hover.set(None);
                start.call(href);
            }))),
        }
    });
    use_context_provider(|| ShellPrefetch(prepare));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_focus_and_fast_pointer_traversal_have_a_shared_limit() {
        let mut budget = Interests::default();
        let start = Timestamp::now();
        let after = |ms| start.checked_add(Duration::from_millis(ms)).unwrap();
        assert!(budget.admit(start, "/games".into()));
        assert!(!budget.admit(after(50), "/maps".into()));
        assert!(budget.admit(after(400), "/maps".into()));
        assert!(!budget.admit(after(900), "/games".into()));
        for i in 1..=10 {
            assert!(budget.admit(after(i * 1000), format!("/games/{i}")));
        }
        assert!(!budget.admit(after(20_000), "/settings".into()));
        assert!(budget.admit(after(60_000), "/settings".into()));
    }
}
