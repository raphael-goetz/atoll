# Publish the static site

## Prepare the page

Run `cargo xtask site` and open `target/site/index.html`. This preview and
`cargo xtask site --single target/site-single.html` carry a preview notice and
ask search engines to leave them out. Neither command reads private details.

1. Copy [publish.example.toml](../../crates/atoll-site/publish.example.toml)
   to `site/publish.toml` at the repository root. Create `site/` if needed.
   Git ignores this file. Its **contents will be public** on the pages.
2. Replace the sample values. Give the final HTTPS address without a trailing
   slash, a contact email, the host’s name and country, and the operator’s name
   and address lines. Only if an imprint is unnecessary where you live, remove
   the whole imprint section and put `imprint = false` above the first section.
3. Set the invitation label and HTTPS link, or remove the whole join section.
   The button then goes to “Where it stands”. Set `repository` only when
   visitors can get the code there. Without it the page says Atoll is not
   available to download. Omit `licence` if the wording is not ready.
4. Check the [pictures](../../crates/atoll-site/pictures/). Keep
   `studio-home.webp`, `studio-new-game.webp` and `studio-map.webp` at 1440 × 900.
   Home loads first. For a new sharing picture, capture
   `target/site/preview.html` at 1200 × 630 and save it as `preview.png` in the
   same pictures folder. Check the descriptions against the final images.
   After map edits, copy `target/site/network.svg` to `design/network.svg`.

The English and German privacy notice is **starting text, not legal advice**.
Check the host’s actual logging and retention, disable injected analytics and
review local requirements before publishing. The text covers
[access, erasure and complaints under Articles 15, 17 and 77](https://eur-lex.europa.eu/eli/reg/2016/679/oj/eng).
The host receives the visitor’s IP address and requested path. The static
pages use no scripts, counters, cookies or third-party assets.

## Build and inspect

Run `cargo xtask site --publish site/publish.toml`. A failed check lists the
problems together and leaves the previous output alone. Fix the file and run
the command again. The command uploads nothing.

Open `target/publish/index.html`. Check the copy, the pictures, the figures in
`numbers.html`, the press kit and the contact pages. The error page uses the
published URL path so it works when a visitor mistypes a nested address.
Upload only the contents of `target/publish/` or `target/atoll-site.zip`.

## Choose one way to upload

- **Static host.** Use the host’s upload screen. For example,
  [Cloudflare Pages Direct Upload](https://developers.cloudflare.com/pages/get-started/direct-upload/)
  accepts a folder or ZIP. Check that `index.html` is at the top level.
- **GitHub Pages.** Put the folder contents at the root of a dedicated
  [publishing branch](https://docs.github.com/en/pages/getting-started-with-github-pages/configuring-a-publishing-source-for-your-github-pages-site).
  Select that branch and root in Settings → Pages. Include the project path in `address`.
- **Your server.** Copy the folder contents to the HTTPS document root.
  Serve `404.html` with status 404 and translate the rules in `_headers`
  into the server’s response header settings.

[Cloudflare Pages](https://developers.cloudflare.com/pages/configuration/headers/)
and [Netlify](https://docs.netlify.com/manage/routing/headers/) use `_headers`.
Check the actual response headers after deployment. Other hosts may ignore
the file. Keep the script restriction and the generated SVG style hashes.

## Check the live site

1. Open the configured address over HTTPS.
2. Check that the sharing card shows the PNG and the correct title.
3. Open a missing nested page and follow its home link.
4. Try the main button and confirm its destination.
5. Read the imprint, if enabled, and both languages of the privacy notice.
6. On a phone, open a Studio picture and expand a question.
