use super::MediaFrame;
use crate::{Button, ButtonVariant, Glyph, motion::use_reduced_motion};
use dioxus::prelude::*;

/// Inline player with a required still image. Supply a document-unique `id`,
/// a short accessible `label` and native `track` children in `captions`.
/// Omit `src` for a poster preview. Autoplay is opt-in, muted and limited
/// to browsers that explicitly report no reduced-motion preference.
#[component]
pub fn VideoFrame(
    id: String,
    label: String,
    poster: String,
    src: Option<String>,
    captions: Option<Element>,
    #[props(default)] autoplay: bool,
    #[props(default)] pixelated: bool,
    #[props(default = (16, 9))] ratio: (u16, u16),
) -> Element {
    let source = src.filter(|url| !url.trim().is_empty());
    let key = source.as_deref().unwrap_or_default().to_owned();
    rsx! {
        MediaFrame { ratio, pixelated,
            VideoPlayer { key: "{key}", id, label, poster, source, captions, autoplay }
        }
    }
}

#[component]
fn VideoPlayer(
    id: String,
    label: String,
    poster: String,
    source: Option<String>,
    captions: Option<Element>,
    autoplay: bool,
) -> Element {
    let mut started = use_signal(|| false);
    let mut failed = use_signal(|| false);
    let reduced = use_reduced_motion();
    let available = source.is_some() && !failed();
    let automatic = available && autoplay && !reduced();
    let play_id = id.clone();
    #[cfg(target_arch = "wasm32")]
    {
        let target = id.clone();
        let mut was_automatic = use_signal(|| false);
        use_effect(use_reactive((&automatic,), move |(automatic,)| {
            if was_automatic.replace(automatic) && !automatic {
                playback(&target, "pause");
            }
        }));
    }
    rsx! {
        video {
            id: "{id}", aria_label: label, poster, src: source, playsinline: true, preload: "none",
            controls: available, autoplay: automatic, muted: automatic,
            onplaying: move |_| started.set(true),
            onended: move |_| started.set(false),
            onerror: move |_| failed.set(true),
            {captions}
        }
        if failed() {
            p { class: "ui-video-message", role: "alert", "Video unavailable. Check the source and try again." }
        } else if !started() {
            div { class: "ui-video-play", "data-mounted": cfg!(target_arch = "wasm32").to_string(),
                Button { label: "Play video", icon: Glyph::Play, variant: ButtonVariant::Primary,
                    controls: id.clone(), disabled: !available,
                    on_press: move |_| {
                        crate::focus_id(&play_id);
                        playback(&play_id, "play");
                    }
                }
                if !available {
                    span { class: "ui-caption", "Poster only" }
                }
            }
        }
    }
}

// Request play inside the user gesture. If the browser declines, the poster,
// button and native controls remain available. A media error has its own UI.
fn playback(_id: &str, _action: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        use wasm_bindgen_futures::{JsFuture, spawn_local};
        if let Some(video) = web_sys::window()
            .and_then(|win| win.document())
            .and_then(|doc| doc.get_element_by_id(_id))
            && let Some(method) = crate::motion::method(&video, _action)
            && let Ok(result) = method.call0(&video)
            && let Ok(promise) = result.dyn_into::<web_sys::js_sys::Promise>()
        {
            spawn_local(async move {
                let _ = JsFuture::from(promise).await;
            });
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-video-play,.ui-video-message {
  grid-area:1/1; position:relative; max-inline-size:calc(100% - var(--space-4));
  background:var(--canvas); padding:var(--space-2); color:var(--text)
}
.ui-video-play { display:grid; justify-items:center; gap:var(--space-1) }
/* Without the app, leave native controls unobstructed. The catalog is a still. */
.ui-video-play[data-mounted=false]:not(.gallery *):not(:has(:disabled)) { display:none }
.ui-media-frame > video:focus-visible { outline-offset:calc(-1 * (var(--stroke-offset) + var(--stroke-focus))) }
"#;
