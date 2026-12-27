# Publish the static site

These steps turn the landing page into a folder and a ZIP file that you upload
yourself. No command here uploads anything.

## Before you start

1. Install [Git](https://git-scm.com/downloads) and
   [Rust with rustup](https://rustup.rs/). On a Mac, also run
   `xcode-select --install` once for the compiler tools.
2. Get the code: clone the repository with `git clone` and its address, or use
   the copy you have.
3. Open a terminal in the project folder, the one with `Cargo.toml` and this
   `docs` folder. Run every command on this page there.
4. Find out the final address of the site. A host such as Cloudflare Pages
   shows it when you create the project, so create the project first. The pages
   contain their own address, so a wrong one breaks the sharing card.

Run `cargo xtask site` and open `target/site/index.html` for a preview. The
first build takes several minutes. This preview and the one-file handout from
`cargo xtask site --single target/site-single.html` carry a preview notice and
ask search engines to leave them out. Neither command reads private details.

## Fill in your details

1. Copy the example file:

   ```sh
   mkdir -p site
   cp crates/atoll-site/publish.example.toml site/publish.toml
   ```

   Git ignores the whole `site/` folder. What you write into the file
   **will be public** on the pages.
2. Open `site/publish.toml` in a plain text editor and replace every sample
   value. Keep the straight quotation marks around each text, as in
   `name = "Example operator"`. Write a list as `["Street 1", "Town"]`.

| Field | What to enter |
| --- | --- |
| `address` | The final address with `https://` and without a slash or `index.html` at the end |
| `email` | The address for contact, shown on the pages |
| `repository`, `licence` | The link to the code and one line about its licence. Set both, or remove both while visitors cannot get the code. The page then says that Atoll cannot be downloaded yet |
| `[join]` | The text and the link of the main button. Remove the whole section and the button goes to “Where it stands” |
| `[host]` | The name of the company that serves the pages and the link to its own privacy notice |
| `[operator]` | Your name, or the name of whoever is responsible. The privacy notice always shows it |
| `[imprint]` | The lines of your postal address. A phone number can be another line, if you need a second way to be reached |

Only if you do not need an imprint where you live, remove the `[imprint]`
section and put `imprint = false` above the first section.

The English and German privacy notice is a plain starting point and no legal
advice, so compare it with your host’s own notice before you publish. It assumes
that the host adds no visitor statistics. Switch them off if it does.

The imprint and the privacy notice ask search engines to leave them out, and the
sitemap does not list them. An address can still stay public after you remove it:

- GitHub Pages keeps it in the history of the publishing branch.
- Other hosts may keep earlier uploads reachable under their own addresses until
  you delete them there.

## Build and inspect

Run `cargo xtask site --publish site/publish.toml`. A failed check lists all
problems together and leaves the previous output alone. Fix the file and run
the command again.

Open `target/publish/index.html`. Read the front page, `numbers.html`, the press
kit, the imprint and the privacy notice. The error page `404.html` only looks
right on the host, because it uses the final address.

## Choose one way to upload

Upload only the contents of `target/publish/` or `target/atoll-site.zip`.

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
Other hosts may ignore the file. Keep the script restriction and the generated
SVG style hashes.

If your own domain runs through Cloudflare, switch off its Email Address
Obfuscation. It hides email addresses behind a script, and the site allows no
scripts, so visitors could not read yours.

## Check the live site

1. Open the configured address over HTTPS.
2. Check that the sharing card shows the PNG and the correct title.
3. Open a missing nested page and follow its home link.
4. Try the main button and confirm its destination.
5. Read the imprint, if enabled, and both languages of the privacy notice.
   Check that the email address is readable there and in the press kit.
6. Open the page source in the browser and search for `<script`. There must be
   none. If there is one, the host added it.
7. Open the browser’s developer tools and check that the site has set no cookie.
   Check there too that the response has the headers from `_headers`.
8. On a phone, open a Studio picture and expand a question.

A new upload reaches returning visitors after about five minutes.

## For developers

**Pictures.** They are in the repository, and publishing needs no new ones. To
replace one in [pictures](../../crates/atoll-site/pictures/), keep its name:

- `studio-home.webp`, `studio-new-game.webp` and `studio-map.webp` are
  1440 × 900. Set that size and a pixel ratio of 1 in the browser’s responsive
  view, take the picture and convert it with
  `cwebp -noalpha -q 85 shot.png -o studio-home.webp`.
- `preview.png` is the sharing card. Take `target/site/preview.html` at
  1200 × 630 and remove the metadata with
  `magick shot.png -strip -define png:exclude-chunks=date,time preview.png`.

The build refuses pictures of another size and pictures that carry dates, places
or text. The descriptions for people who cannot see the pictures are in `SHOTS`
in [assets.rs](../../crates/atoll-site/src/assets.rs). Check them against the new
pictures.

**Drawing.** After map edits, copy `target/site/network.svg` to
`design/network.svg`, which the README shows.
