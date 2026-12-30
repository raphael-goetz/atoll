# Publish the static site

These steps package the landing page and the server guide in a folder and a
ZIP file that you upload yourself. No command here uploads anything. GitHub can
also [build and upload the pages](#let-github-build-and-upload-it) after every
change. [Atoll's own page](https://raphael-goetz.github.io/atoll/) works that way.

## Before you start

1. Install [Git](https://git-scm.com/downloads) and
   [Rust with rustup](https://rustup.rs/). On a Mac, also run
   `xcode-select --install` once for the compiler tools.
2. Clone [Atoll](https://github.com/raphael-goetz/atoll) or use your existing
   checkout.
3. Open a terminal in the project folder, the one with `Cargo.toml` and this
   `docs` folder. Run every command on this page there.
4. Find out the final address of the site. A host such as Cloudflare Pages
   shows it when you create the project, so create the project first. The pages
   contain their own address, so a wrong one breaks the sharing card.

Run `cargo xtask site` for a preview. The preview and published site use the
`wasm32-unknown-unknown` target from [the toolchain file](../../rust-toolchain.toml).
The first build can take several minutes. Like Studio, it installs the
`wasm-bindgen` CLI version in `Cargo.lock` if needed.

Open `target/site/index.html` for the landing page and
`target/site/docs/index.html` for the guide. You can read both directly from
disk. Use a web host to check the animation, search and Copy buttons.

The guide follows the parts above **Project** in `docs/SUMMARY.md`.
Each entry there under `guide/` becomes a page with the same filename ending
in `.html`. Links between those pages stay on the site. Links to the rest of
the book open the source repository.

To share a single file with still pictures, run
`cargo xtask site --single target/site-single.html`. This handout links to the
guide on GitHub and needs no WebAssembly target. The preview and handout carry
a preview notice and ask search engines to leave them out.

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
| `repository`, `licence` | Set both together to change the source links, clone command and footer license line. Omit both to use the Atoll repository and no custom license line |
| `[join]` | Optional invitation beside **Build Atoll** and **Look around**. Set `label` and `link` or remove the whole section |
| `[host]` | The name of the company that serves the pages and the link to its own privacy notice |
| `[operator]` | Your name, or the name of whoever is responsible. The privacy notice always shows it |
| `[imprint]` | The lines of your postal address. A phone number can be another line, if you need a second way to be reached |

For Atoll, use the repository linked above and the
[license split](../adr/0012-licensing.md) “GPL-3.0-only except atoll-types,
atoll-client and atoll-game-sdk (MIT OR Apache-2.0)”.

Only if you do not need an imprint where you live, remove the `[imprint]`
section and put `imprint = false` above the first section.

The English and German privacy notice is a plain starting point and no legal
advice, so compare it with your host’s own notice before you publish. It assumes
that the host adds no visitor statistics. Switch them off if it does.

The imprint and the privacy notice ask search engines to leave them out, and the
sitemap does not list them. An address can still stay public after you remove it:

- GitHub Pages keeps it in the history of a publishing branch.
- Other hosts may keep earlier uploads reachable under their own addresses until
  you delete them there.

## Build and inspect

Run `cargo xtask site --publish site/publish.toml`. A failed check lists all
problems together and leaves the previous output alone. Fix the file and run
the command again.

Open `target/publish/index.html`. Follow **Docs** and open a chapter. Check
its links to the next chapter and the front page. Read `numbers.html`, the
press kit, licenses, privacy notice and the imprint if enabled. Check
`404.html` on the host because its links start at the configured site path.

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
Other hosts may ignore the file. Preserve the generated content security policy.
Serve `.wasm` as `application/wasm` and `.js` as `text/javascript`. If the host
serves a precompressed `.gz` copy, keep the original content type and send
`Content-Encoding: gzip`.

If your own domain runs through Cloudflare, switch off its Email Address
Obfuscation. It hides email addresses behind a script that the site's policy
blocks, so visitors could not read yours.

## Let GitHub build and upload it

The [site workflow](../../.github/workflows/site.yml) runs the command above on
GitHub whenever `main` changes something the pages show. It needs no publishing
branch, so your details stay out of the history. Do this once, in a terminal
with the [GitHub command line](https://cli.github.com/) signed in.

1. Fill in and check `site/publish.toml` as described above. For GitHub Pages,
   `address` is `https://`, your account, `.github.io/` and the project name.
2. In the repository, open **Settings → Pages** and choose **GitHub Actions** as
   the source.
3. Save your details as a secret and switch the workflow on:

   ```sh
   gh secret set SITE_DETAILS < site/publish.toml
   gh variable set PUBLISH_SITE --body true
   ```

4. Under **Actions → Site**, choose **Run workflow**. The finished run links to
   the page.

To change your details, edit the file, save the secret again and run the workflow
once more. To take the pages offline, use **Settings → Pages** and set
`PUBLISH_SITE` to `false`.

## Check the live site

1. Open the configured address over HTTPS.
2. Check that the sharing card shows the PNG and the correct title.
3. Open a missing nested page and follow its home link.
4. Follow **Build Atoll** to the source commands. Check **Get the code** and
   the invitation link if you added one.
5. Read the imprint, if enabled, and both languages of the privacy notice.
   Check that the email address is readable there and in the press kit.
   **Contact** at the bottom of a page leads to the address in the imprint. A
   site without an imprint opens the visitor's mail program instead.
6. The home page loads its controls and, when motion is enabled, the renderer.
   Guide pages load only the reader from `voyage/`. Press `/` to focus search
   and check that the browser requests the guide index only then. Press a page
   in the list beside the text. Only the text changes, and the browser requests
   that one page. Go back and check that you are where you were reading. Go to
   the press kit and the home page. The header stays where it is. On the home
   page, press the picture of Studio Home. It opens large on the page and closes
   with **Close**, with Escape or with a press beside it. Check that the host
   added no other scripts. Turn scripts off and confirm the text, pictures and
   links still work.
7. Open the browser’s developer tools and check that the site has set no cookie.
   If your host reads `_headers`, check there too that the response has them.
8. Try a narrow screen, keyboard navigation and reduced motion. Check that
   the source link opens the public repository.

On hosts that respect `_headers`, browsers can reuse a cached page for five
minutes. The browser modules get new filenames when their contents change, and
the style sheets get a new version in their address.
The home page’s **Reset example** can replay Tern’s approval animation.
The example creates no Studio draft.

## For developers

`cargo xtask site` checks the browser modules and their bindings against
separate transfer budgets. The home page allows 1,600,000 bytes for the
renderer and controls together. The guide reader allows 60,000 bytes. It
also exchanges docs pages in place, so a visitor loads it once and then only
the text of each page.
The search index loads separately when the search field receives focus.

**Moving between docs pages.** A plain press on a link to another docs page
gets that page in the background. The
[reader](../../crates/atoll-voyage/src/web/reader/exchange.rs) then exchanges
the article, **On this page**, next and previous, the title, the description
and the canonical address. The header, the search field and the list of all
pages stay. A pointer, a finger or the keyboard focus on a link gets its page
early unless the browser saves data. The browser loads the address the normal
way if the page cannot be read, takes longer than three seconds, or needs
another program or style sheet than the open one. The build puts a version into
the addresses of both, so a visitor gets the new look with the next page after
an update. **Learn Atoll** has another layout and always loads normally.

**Moving between all other pages.** These pages load normally. The shared style
sheet asks the browser to fade the content for 140 milliseconds and to leave the
header where it is, so the header has the same contents and the same width on
every page. Browsers without this feature switch at once, and so do all browsers
for people who ask for less motion.

**First paint.** Nothing changes its place after the first paint.

- A control that needs a program is in the HTML at its final size. Search and
  Copy are hidden only where scripts are off. If somebody types before the
  program is ready, the program reads the field when it starts.
- On the home page an element with the class `live` waits unseen in its place
  until the demos run. One with the class `static` shows the words of the still
  page until then. If the two differ in size, put them into one element with the
  class `swap`.
- Every picture has a width and a height or lies in a box with a fixed shape.
- The three fonts load together with the style sheet. If the large text font is
  late, that visit keeps the system font.

**Scenes.** The site draws still pictures with [Voyage](../../crates/atoll-voyage/README.md)
and [Tide](../../crates/atoll-tide/README.md). The browser uses the same Rust
scenes for animation. To preview one without building the site, run
`cargo run -p atoll-voyage --bin look -- title --size hero --calm --out target/title.png`.
Follow the [art guide](../../crates/atoll-voyage/art/README.md) for new sprites.

**Site pictures.** The [pictures folder](../../crates/atoll-site/pictures/)
contains the icons, Studio views and sharing card. Keep their filenames.

- Use a pixel ratio of 1 and crop each Studio view to its subject. The home
  screen (`studio-home.webp`) is 1440 × 476, the new game dialog
  (`studio-new-game.webp`) is 606 × 248 and the map toolbar
  (`studio-map.webp`) is 628 × 72. Convert each crop with the matching
  filename, for example `cwebp -noalpha -q 85 shot.png -o studio-home.webp`.
- Render the 1200 × 630 sharing card (`preview.png`) with the
  [wordmark export commands](../../design/banner.md#export). They also produce
  the README banner and the separate 1280 × 640 GitHub image.
- For the island icon, keep the SVG and its 16, 32, 180 and 512 pixel PNG
  versions in sync.

The build checks the dimensions and metadata of the Studio views and sharing
card. The descriptions of the Studio views are in `SHOTS`
in [assets.rs](../../crates/atoll-site/src/assets.rs). Check them against the new
pictures.

Before sharing pictures, check for player names, private addresses and other
installation details. Keep the [README banner](../../README.md)
and its alternative text in sync.
