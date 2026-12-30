//! Poll each visible section independently, without resetting its editor or
//! the age of the last good reading when the operator retries.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode};
use dioxus::prelude::*;

use crate::{
    live::{self, Kept, memory::Query},
    workspace::Session,
};

pub(crate) fn use_poll<T: 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    interval_ms: u32,
    load: impl Fn(Client) -> F + Copy + 'static,
) -> (Signal<Kept<T>>, UseFuture) {
    let Session { expired, .. } = use_context::<Session>();
    let (state, task, _) = use_loop(
        Kept::default,
        interval_ms,
        async move |client, _: &mut ()| {
            let response = load(client).await;
            if matches!(&response, Err(e) if e.code == ErrorCode::Unauthorized) {
                expired.call(());
            }
            response.map(|value| (value, true))
        },
    );
    (state, task)
}

/// Display a previous answer immediately. Keep forms and decisions waiting
/// until the first successful poll of this mount. Per-task state such as
/// server names survives ticks but is reset by a manual restart.
pub(crate) fn use_list<T: Clone + 'static, S: Default + 'static>(
    query: Query,
    interval_ms: u32,
    load: impl AsyncFn(Client, &mut S) -> Result<T, ApiError> + Copy + 'static,
) -> (Signal<Kept<T>>, UseFuture, Signal<bool>) {
    let first = query.clone();
    use_loop(
        move || first.last(),
        interval_ms,
        async move |client, state: &mut S| {
            let mut checked = false;
            let result = query
                .run(async {
                    checked = true;
                    load(client, state).await
                })
                .await;
            result.map(|value| (value, checked))
        },
    )
}

/// If the initial poll was prepared before navigation, a press must
/// trigger a fresh read without waiting for the periodic timer.
pub(crate) fn use_verify<T: 'static>(
    wanted: bool,
    data: Signal<Kept<T>>,
    verified: Signal<bool>,
    mut refresh: UseFuture,
) {
    let mut asked = use_signal(|| false);
    use_effect(use_reactive((&wanted,), move |(wanted,)| {
        if wanted && !verified() && !*asked.peek() && data.read().value.is_some() {
            asked.set(true);
            refresh.restart();
        }
    }));
}

fn use_loop<T: 'static, S: Default + 'static>(
    initial: impl FnOnce() -> Kept<T>,
    interval_ms: u32,
    load: impl AsyncFn(Client, &mut S) -> Result<(T, bool), ApiError> + Clone + 'static,
) -> (Signal<Kept<T>>, UseFuture, Signal<bool>) {
    let client = use_context::<Session>().client;
    let mut state = use_signal(initial);
    let mut verified = use_signal(|| false);
    let task = use_future(move || {
        let load = load.clone();
        async move {
            let mut local = S::default();
            loop {
                live::wait_until_visible().await;
                let response = load(client(), &mut local).await;
                let unauthorized = matches!(&response, Err(e) if e.code == ErrorCode::Unauthorized);
                if let Ok((_, checked)) = &response
                    && *verified.peek() != *checked
                {
                    verified.set(*checked);
                }
                state.write().update(response.map(|(value, _)| value));
                if unauthorized {
                    return;
                }
                live::wait(interval_ms).await;
            }
        }
    });
    (state, task, verified)
}
