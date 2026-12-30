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
            response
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
        async move |client, state: &mut S| query.run(load(client, state)).await,
    )
}

fn use_loop<T: 'static, S: Default + 'static>(
    initial: impl FnOnce() -> Kept<T>,
    interval_ms: u32,
    load: impl AsyncFn(Client, &mut S) -> Result<T, ApiError> + Clone + 'static,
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
                if response.is_ok() && !*verified.peek() {
                    verified.set(true);
                }
                state.write().update(response);
                if unauthorized {
                    return;
                }
                live::wait(interval_ms).await;
            }
        }
    });
    (state, task, verified)
}
