//! Poll each visible section independently, without resetting its editor or
//! the age of the last good reading when the operator retries.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode};
use dioxus::prelude::*;

use crate::{
    live::{self, Kept},
    workspace::Session,
};

pub(crate) fn use_poll<T: 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    interval_ms: u32,
    load: impl Fn(Client) -> F + Copy + 'static,
) -> (Signal<Kept<T>>, UseFuture) {
    let Session {
        client, expired, ..
    } = use_context::<Session>();
    let mut state = use_signal(Kept::default);
    let task = use_future(move || async move {
        loop {
            live::wait_until_visible().await;
            let response = load(client()).await;
            let unauthorized = matches!(&response, Err(e) if e.code==ErrorCode::Unauthorized);
            state.write().update(response);
            if unauthorized {
                expired.call(());
                return;
            }
            live::wait(interval_ms).await;
        }
    });
    (state, task)
}
