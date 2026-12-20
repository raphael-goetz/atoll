# Motion and media

Use movement to introduce a page or explain a change of view. Leave telemetry,
drafts, validation messages and live logs in place. These components ship in
`atoll-ui`. Load [the shared stylesheet](foundation.md) once.

## First reveal

`Reveal` renders its children in a plain `div`. The server sends readable
content. On the web, Dioxus delivers the first intersection through
`onvisible`. Only browsers with an observer and permission to animate enter
the waiting state. Focus inside the block skips the entrance immediately.
Reduced motion keeps the final layout visible.

```rust
rsx! {
    Reveal { class: "ui-stack", stagger_ms: 50,
        h2 { "Walk the route" }
        p { "Check the path from the pier to the mill." }
        AnimatedLink { href: "#route", label: "Open the route" }
    }
}
```

The default animates the whole block over 300 ms with a 4 px rise, a fade
and a 4 px blur. A positive `stagger_ms` offsets direct element children.
The sixth and later children share the last delay. No delay exceeds 250 ms.
Pass `enabled: false` for static content. Keep controls that must remain
fixed during interaction outside the animated group.

The [page sections](sections.md) `Section`, `SectionHeader`, `Hero`, `CtaBand`, `FeatureRow`,
`FeatureGrid`, `BentoGrid`, `StatsBand`, `LogoWall`, `Marquee` and `Footer`
enable the effect by default. Pass `reveal: false` to skip it. The grid
owns the entrance for its cards. Turn off the nested wall's reveal inside
a marquee so the two copies move as a unit. The marquee's pause control
works independently.

## Links, transitions and edges

- `AnimatedLink` takes a visible `label` and a trusted `href`. It keeps
  ordinary link behavior and an underline at rest. Hover and focus sweep
  a heavier line across the text. Keyboard focus also shows the shared ring.
- `ViewTransition::start(move || night.toggle())` wraps a short state change.
  Prepare data first. The helper uses
  [document.startViewTransition](https://developer.mozilla.org/en-US/docs/Web/API/Document/startViewTransition)
  when available and lets Dioxus apply the change before the new snapshot.
  On the server, with reduced motion or without browser support, it runs the
  update directly. Keep authorization and routing in the owning view.
- Place `ProgressiveBlur` after the scrolling child in a positioned wrapper.
  Use `edge: Side::Top`, `Right`, `Bottom` (default) or `Left`. The default
  `depth` is 64 CSS pixels, capped at half the wrapper. Combine siblings for
  opposite edges. The veil fades to the canvas. Set `--blur-surface` on
  `.ui-progressive-blur` for another surface. The veil passes pointer events
  through and disappears on focus within the wrapper or in forced colors.
  Keep essential text and the marquee pause control clear of the veil.

## Preview frames

`MediaFrame` reserves a 16∶9 box. Supply `ratio: (4, 3)` or another pair of
positive integers to change it. A zero dimension falls back to 16∶9. Images
fill the frame, so choose a crop that preserves the subject. Use
`pixelated: true` for sprites and pixel art. Give informative images a useful
`alt` and decorative ones an empty alternative.

```rust
rsx! {
    VideoFrame {
        id: "route-film", label: "Walk from the pier to the mill",
        poster: "route.png", src: "route.webm", pixelated: true,
        captions: rsx! {
            track { kind: "captions", srclang: "en", label: "English", src: "route.vtt" }
        }
    }
}
```

`VideoFrame` accepts the same ratio and rendering options. Give it a unique
`id`, a descriptive `label` and a still image. Supply caption tracks for speech
and meaningful sounds. Omit `src` to show a poster with a disabled play
action. Playback uses native controls. The mounted overlay transfers focus
to the player when activated. Without scripting, a playable video keeps the
native controls unobstructed. A failed source shows an error.

Autoplay defaults to off. When requested it is muted, waits for an explicit
no-preference result and pauses when the preference changes to reduced
motion. The host must allow the media and caption URLs. The bundled
Studio policy in `crates/atoll/src/studio.rs` currently blocks video.
Use a same-origin still there until the host allows local media.

## Carousels

Give `Carousel` a unique track `id`, a short subject `label` and one
`Element` per slide. The [carousel pattern](https://www.w3.org/WAI/ARIA/apg/patterns/carousel/)
already describes the group and its slides. Omit “carousel” from the name.

```rust
rsx! {
    Carousel { id: "route-scenes", label: "Route landmarks",
        slides: vec![
            rsx! { MediaFrame { img { src: "pier.png", alt: "Landing pier" } } },
            rsx! { MediaFrame { img { src: "mill.png", alt: "Mill above the bay" } } },
        ],
    }
}
```

Scroll or swipe the track, use Previous and Next, or press Left and Right
on the track or its controls. The counter follows the nearest slide.
Buttons and arrows wrap. A single slide disables navigation and an empty
list displays a message. The static document keeps every slide available
by scrolling. In the mounted component only the current slide is interactive.

Leave `autoplay` off for interactive or detailed content. When enabled with
multiple slides, rotation advances every six seconds. The first button
pauses or starts rotation. Hover suspends it. Keyboard focus and manual
navigation stop it until explicitly restarted. Reduced motion removes
automatic rotation and smooth scrolling. The slide group makes polite
announcements only while rotation is stopped.

## Inspecting pixels

Mount `Lightbox` conditionally and remove it in `on_dismiss`. Keep the opener
mounted for focus return. The [shared Modal](overlays.md#modal-behavior)
owns the dialog title, focus trap, scroll lock, Escape and Close. Supply a
unique ID and reserve its `-title`, `-image` and `-image-help` suffixes.

```rust
rsx! {
    if inspecting() {
        Lightbox {
            id: "tile-view", title: "Pier tiles", initial_zoom: 8,
            images: vec![LightboxImage::new("planks.png", "Oak planks", 16, 16)],
            on_dismiss: move |_| inspecting.set(false),
        }
    }
}
```

Pass the original width and height in pixels. `initial_index` is zero-based
and defaults to the first image. Zoom runs from 1× (default) to 32× in
whole steps. An image change keeps the zoom and recenters the view.

The toolbar keeps Previous and Next visible. Below 32rem of available toolbar
width, open More to zoom. For a single image the zoom controls stay visible at
every width. Use Left and Right inside the toolbar to move between controls.

| Task | Keyboard | Pointer |
|---|---|---|
| Pan | Focus the image region and use the arrows | Drag, scroll or swipe |
| Change image | Page Up or Page Down, or Left and Right outside the image region and toolbar | Previous image or Next image |
| Zoom | Plus, minus or 0 for actual size | Zoom in or Zoom out |
| Close | Escape | Close |

## Review

Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html`.
The standalone theme pages use `#motion`. Check the 320 px, 390 px and
desktop previews in both themes and with text enlarged. Static examples
show the final reveal, an inline viewer and a poster without a movie.
In a mounted view, check observer cleanup after scrolling away and back,
focus through the viewer in both directions, swipe the carousel, switch
motion preferences mid-playback and verify the caption track.
