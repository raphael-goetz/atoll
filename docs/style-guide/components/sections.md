# Page sections

Build a landing page, a first-run introduction or a guide from the components in
`crates/atoll-ui/src/sections.rs`. Mount them inside the existing `UiRoot` or
serve `atoll_ui::stylesheet()` on a page with the `ui` class. These blocks take
display data and destinations from their owner. Keep account checks, drafts
and operations in the host.

## Page outline

Use one `main` and one page title. A standalone `Hero` supplies the h1. Inside
Studio the shell already supplies both, so use `level: SectionLevel::H2` on
the hero. Heading rank is independent of visual size. Use `H3` for cards and
rows beneath an h2, and increase the rank when nesting a guide further.

```rust
use atoll_ui::*;
use dioxus::prelude::*;

#[component]
fn IslandGuide() -> Element {
    rsx! {
        main {
            Hero {
                id: "welcome",
                title: "Open your first island",
                lead: "Set up a lobby and try the route from spawn.",
                media: HeroMedia::Image("island.svg".into()),
                primary: SectionLink::new("Choose a host", "#setup"),
            }
            Section { id: "setup", labelled_by: "setup-title", band: true, reveal: false,
                SectionHeader {
                    id: "setup-title", title: "Choose a host",
                    eyebrow: "Step 1 of 3", tone: SectionTone::Blue,
                    lead: "Start on this machine or pick a connected node.",
                }
                FeatureGrid {
                    Feature { icon: Glyph::Servers, title: "This machine",
                        copy: "Keep the lobby and its files together." }
                    Feature { icon: Glyph::Map, title: "A connected node",
                        copy: "Choose the machine that already has the map." }
                }
            }
        }
        Footer {
            brand: rsx! { div { class: "ui-row", IslandMark {} AtollWordmark {} } },
            columns: vec![FooterColumn {
                heading: "Guides".into(),
                links: vec![SectionLink::new("Host selection", "#setup")],
            }],
            legal: "Project notices",
        }
    }
}
```

Give each section a stable fragment ID. A named `Section` takes the ID of
its visible heading in `labelled_by`. Omit that prop for a purely visual
group. `Hero` and `CtaBand` reserve the supplied ID and its `-title` suffix.
Use trusted URLs in `SectionLink` and short names that describe where they
lead. Hero, feature row and closing actions use the [large button](controls.md)
with an `href`, so their labels stay on one line. For an operation or form
submission, place a `Button` with an action handler in the section body.

## Composition

| Block | Placement and behavior |
| --- | --- |
| `Container` | Centers a column up to 64 rem wide with fluid side gutters. Use it alone on an existing background. |
| `Section` | Adds a container, vertical padding and spacing between blocks. Alternate the default canvas with `band: true`. |
| `SectionHeader` | Aligns to the start by default. Set `centered: true` for a short introduction. The optional eyebrow renders a medium [`Tag`](display.md#short-labels). `SectionTone` is another name for `TagTone`. Spell out the category. |
| `Hero` | Uses a full-width image or a decorative loop, a headline, a lead and up to two navigation links. Below 32 rem of available width, both actions fill the column with the primary link first. |
| `FeatureRow` | Pairs a 16∶9 illustration with a heading, copy and optional link. Adjacent rows alternate automatically. Set `media_first` to override the wide layout. Below 44 rem of available width, the image comes first. Use an empty `alt` for purely decorative art. |
| `FeatureGrid` | Fits as many columns as the available width allows. Use `Feature` for a decorative icon and an explanation, or add `TeamCard` children. |
| `BentoGrid` | Uses three tracks. A `BentoCard` with `wide: true` spans two. Below 46 rem all cards fill the row. Supply an optional `media` slot, `icon`, link or controls as children. Links stay visible without hover. |
| `TeamCard` | Shows a square decorative portrait, member name, role and optional profile links. Use a public handle approved for display. |
| `StatsBand` | Takes a short accessible label and a list of `SectionStat` pairs with unique labels and already formatted values. Empty data omits the band. |
| `LogoWall` | Wraps named marks in a group. Supply visible text or an image alternative for each identity. |
| `CtaBand` | Closes the main content with a compact invitation over an image and a single destination. The link fills the column below 32 rem, like a hero action. |
| `Footer` | Mount after `main`. Supply a brand block, uniquely named `FooterColumn` groups and a legal line. Empty columns are omitted. |

## Motion and media

`Section` and `SectionHeader` use the shared [first reveal](motion-and-media.md#first-reveal)
by default. Use one entrance per block. For a long section with separately
animated rows, pass `reveal: false` on the section. To introduce a short
section as a unit, disable the nested headers and grids instead. A hero,
closing band or feature row already controls its own header. Reduced motion
and keyboard focus show the final content immediately.

`Hero` and `CtaBand` always use the dark palette over media. Both apply
`--overlay-hero` and cap the brightness of the underlying artwork at 36%.
Even a white frame at the transparent end of the gradient gives the heading
and lead a contrast ratio of 6.41 to 1.

For a silent clip pass `HeroMedia::Video { poster, src: Some(url) }`. Use
`src: None` while the source is unavailable. The same still image sits behind
the video. A reduced-motion request selects the still and hides the video
control. Visitors can also check **Show still image**. Keep the heading and
lead meaningful without movement or sound. Host media locally under the
page's content security policy. The bundled Studio policy in
`crates/atoll/src/studio.rs` permits same-origin images and currently has no
media allowance, so use the image option there.

`Marquee` accepts a unique `id`, a descriptive `label` and static children.
Use `vertical` and `reverse` independently. Reserve the `-pause` ID suffix.
A second, inert copy closes the loop and is hidden from assistive technology.
Keep both IDs and interactive controls out of the repeated subtree. A
`Testimonial` pairs a decorative pixel portrait and visible attribution
with a quotation. A `LogoWall` can also travel in a strip.

Hover or keyboard focus pauses the strip. Checking **Pause motion** lays
out all original items for reading. Reduced motion uses this same static
layout, hides the duplicate and removes the redundant pause control.

## Review

Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html`. The
standalone theme pages also accept `#sections`. The catalog freezes animations
for capture and allows scrolling through the original items. Its video example
shows the poster with no external clip. Check both themes at desktop, 390 px
and 320 px. Tab through the links and pause controls, check the page outline,
and try reduced motion on a mounted page. The gallery uses original SVG art
from `crates/atoll-ui/src/sections/art.rs` and fictional data. Only builds with
the `gallery` feature include those fixtures.
