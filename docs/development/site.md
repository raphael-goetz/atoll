# Build the static site

Run `cargo xtask site` at the repository root. Open `target/site/index.html`
directly. The directory includes the stylesheet, fonts, notices and SVGs.
Open `target/site/press.html` for descriptions, logos and illustrations.
For an offline handout, run `cargo xtask site --single target/site-single.html`.
Neither command starts a server or publishes anything.

After changing the island map, build the site and copy `target/site/network.svg`
to `design/network.svg` for the repository README.

Capture `target/site/preview.html` at 1200 × 630 CSS pixels, at normal zoom.
Save the image as `site/preview.webp` and rebuild. The renderer includes social
image metadata once the photo and site address are available.

Keep the site address (without a trailing slash), repository, contact, licence
line and measured values in `crates/atoll-site/src/facts.rs`. Leave unknown
details as `None`. Run `cargo test -p atoll-site` to check the numbers against
their sources, the generated files, links and contrast.
