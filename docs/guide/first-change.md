# Make your first change

You'll change the password help on Studio's sign-in page, fix the test
that catches it and prepare a pull request.

**You need** Linux or macOS, Git, a C compiler and linker, and
[Rust with rustup](https://rustup.rs/). Follow the [quickstart](quickstart.md#start-from-source)
through step 3. Use a browser to see the page and a GitHub account to send a change.

Check free space with `df -h .`. On one Mac, building the [server alone](../../crates/atoll-server/README.md#debug-baseline)
took about 10 minutes and 4.64 GiB with downloads cached. Building the
Studio test took about 8 minutes with some dependencies already built.

To practice in a clean checkout without starting a network, run
`git status --short --branch`, [change the sentence](#change-the-sentence)
and [run its test](#watch-the-test-fail-and-fix-it). You can skip the browser steps.

## Start a branch

1. Read [Contributing](../../CONTRIBUTING.md#pick-a-change) and search the issues.
2. On [GitHub](https://github.com/raphael-goetz/atoll), choose **Fork**,
   then **Create fork**.
3. Replace `YOUR-LOGIN` with your GitHub name. Download your fork and
   start a branch for this change.

   ```sh
   git clone https://github.com/YOUR-LOGIN/atoll.git
   cd atoll
   git switch -c studio/password-help
   git status --short --branch
   ```

**It worked if Git shows `## studio/password-help` with no files below it.**
Run the remaining commands from this folder.

## Build Studio and start a test network

1. Build the files the browser loads. The [toolchain file](../../rust-toolchain.toml)
   selects Rust and both WebAssembly targets. This command can install
   or replace `wasm-bindgen` in `~/.cargo/bin` to match `Cargo.lock`.

   ```sh
   cargo xtask studio
   ```

   Look for `target/studio/index.html`.
2. To try the templates too, run `cargo xtask games`. The sign-in page
   works without them.
3. Give Atoll an empty data folder. Keep this terminal open so you can
   reuse `trial`. The `:?` stops the command if the name is missing.

   ```sh
   trial=$(mktemp -d "$HOME/atoll-first.XXXXXXXX")
   echo "$trial"
   cargo run --locked -p atoll -- up --data-dir "${trial:?}"
   ```

   Cargo builds and runs the package named by `-p`. It keeps the versions
   in `Cargo.lock` with `--locked` and passes everything after `--` to Atoll.
   To build only, use `cargo build --locked -p atoll`. The first build
   downloads [server data](../../crates/atoll-server/README.md#build-inputs-and-offline-test).
4. Enter a password of at least 12 characters twice. At `Atoll is ready.`,
   open the Studio address in the terminal, usually `http://127.0.0.1:8080/`.
5. Stay signed out. Expand **I forgot my password**.

**It worked if the help says “Ask somebody who runs this network for a new one.”**
Press Ctrl-C and wait for Atoll to exit.

> **Careful.** Keep `--data-dir` on every start. Without it Atoll opens
> `~/.atoll/control`. Repeat step 3 for a fresh folder. The old one stays.
> If another network is running, choose [free ports](troubleshooting.md#startup-and-ports).

## Change the sentence

1. Search for the help text.

   ```sh
   git grep -F 'Ask somebody who runs this network' -- crates/atoll-studio
   ```

   Open [auth.rs](../../crates/atoll-studio/src/auth.rs). The first match
   draws the form. The second tests it.
2. In `SignIn`, replace the first sentence as shown. Keep the space
   after `run`. Leave the test alone for now.

   ```rust
   summary { "I forgot my password" }
   p { "Ask the person who runs this network for a new password. If that is you, run "
       code { "atoll auth reset-password" } " on the machine." }
   ```

3. To see the change in your browser, rebuild Studio and restart Atoll
   in the same terminal.

   ```sh
   cargo xtask studio
   cargo run --locked -p atoll -- up --data-dir "${trial:?}"
   ```

4. Reload. Tab to **I forgot my password** and press Enter. Try a narrow
   window and reduced motion too.

**It worked if the first sentence ends with “for a new password.”**
Still see “a new one”? [Atoll reads the files at startup](../../crates/atoll/src/studio.rs).
Check that you restarted after a successful build. Press Ctrl-C and wait for the prompt.

## Watch the test fail and fix it

1. Run the test that draws the form as HTML.

   ```sh
   cargo test --locked -p atoll-studio entry_says_where_the_password_comes_from
   ```

   `auth::tests::entry_says_where_the_password_comes_from_and_has_a_single_login_form`
   still looks for the old sentence. Expect this failure.

   ```text
   assertion failed: html.contains("Ask somebody who runs this network for a new one.")
   ```

2. Check that the help still tells someone how to get a password.
   Change only the middle assertion in `auth.rs`.

   ```rust
   assert!(html.contains("<summary>I forgot my password</summary>"));
   assert!(html.contains("Ask the person who runs this network for a new password."));
   assert!(html.contains("atoll auth reset-password"));
   ```

3. Repeat the test command. Look for `1 passed`. If you see only
   `running 0 tests`, check the spelling of the filter.
4. Format Studio and check the whole workspace's formatting. Check the
   native and browser builds. Clippy treats warnings as errors here.

   ```sh
   cargo fmt -p atoll-studio
   cargo fmt --all --check
   cargo check --locked -p atoll-studio
   cargo clippy --locked -p atoll-studio --all-targets -- -D warnings
   cargo check --locked --target wasm32-unknown-unknown -p atoll-studio
   ```

**It worked if the test passes and all five commands succeed.**
The browser check leaves `target/studio` unchanged.

Run `git diff -- crates/atoll-studio/src/auth.rs`. Expect two changed lines.
If you're practicing, undo those two edits in your editor and stop here.

## Send a pull request

1. Run [Studio's tests](test-a-change.md) and check that Atoll serves
   every Studio page.

   ```sh
   cargo test --locked -p atoll-studio
   cargo test --locked -p atoll --test studio
   ```

2. Commit the change and its test together.

   ```sh
   git add crates/atoll-studio/src/auth.rs
   git commit -m "Clarify what to ask for on the Studio sign-in page"
   ```

3. Push your branch to your fork.

   ```sh
   git push -u origin studio/password-help
   ```

4. On GitHub, choose **Compare & pull request** from your branch to
   Atoll's `main`. In the [form](../../.github/pull_request_template.md),
   explain why “a new password” is clearer. Link the issue, give steps
   to try the change and list what you checked or couldn't try.
   Choose **Create pull request**.
5. Under **Checks**, look for **Classify changes** and **Fast checks**.
   [Engine skips Studio-only changes](../development/ci.md), so the host
   test in step 1 matters.

**It worked if the pull request shows your change and the checks pass.**
Push any follow-up commits to the same branch.

## What to rebuild

| You changed | Run |
| --- | --- |
| Studio, a shared control or code shared with the server | `cargo xtask studio`, restart Atoll and reload. |
| [Design tokens](../style-guide/README.md#applying-the-tokens) | `cargo xtask tokens`, then follow the Studio row. |
| An [example game](../../crates/atoll-game-sdk/examples/) | `cargo xtask games`, then make a new game. [No restart needed](../../crates/atoll/src/games/mod.rs). |
| Starter files for [`atoll game new`](../../crates/atoll/src/games/project.rs) | `cargo build --locked -p atoll`, then create another project. |
| The terminal, API or server behind `atoll up` | Restart with the `cargo run` command above. |
| The [standalone server](../../crates/atoll-server/README.md#run-locally) | `cargo build --locked -p atoll-server`. There is no `cargo xtask server`. |
| A test | Repeat the filtered test. |
| This guide | `cargo xtask docs` builds the book and checks links. |

With [`embed-studio` or `embed-games`](../../crates/atoll/build.rs), rebuild
the files first, then the executable with the same features.

Reuse `CARGO_TARGET_DIR` if set. `cargo clean -p atoll-studio` frees space
but makes Cargo rebuild Studio next time. You can regenerate `target/studio`
and `target/games`. Keep the [cached server data](../../crates/atoll-server/README.md#build-inputs-and-offline-test)
for offline builds. Delete the trial folder only after stopping Atoll and
checking you no longer need that network.

## Next

[Test a change](test-a-change.md) to Parkour's player limit.
