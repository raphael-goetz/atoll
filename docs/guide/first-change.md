# Make your first change

You'll change a sentence on the Studio sign-in page, see it in your browser,
fix the test that catches the change and prepare a pull request.

**You need** Linux or macOS, Git, a GitHub account, a browser, a C compiler
and linker, and [Rust with rustup](https://rustup.rs/). Follow the
[tool setup](quickstart.md#start-from-source) through step 3. You can try
Studio, the web app, without joining Minecraft.

Check free space with `df -h .`. On one Mac a fresh debug build of the
[server alone](../../crates/atoll-server/README.md#debug-baseline) took
about 10 minutes and used 4.64 GiB with downloads already cached. Allow
more time and space for downloads, Studio and tests.

## Start a branch

1. Read [Contributing](../../CONTRIBUTING.md#pick-a-change) and search the
   issues before starting a fix of your own.
2. On [Atoll on GitHub](https://github.com/raphael-goetz/atoll), choose
   **Fork**, then **Create fork**. This gives you a copy you can push to.
3. Replace `YOUR-LOGIN` with your GitHub name. Download your fork and make a
   branch to keep this change separate.

   ```sh
   git clone https://github.com/YOUR-LOGIN/atoll.git
   cd atoll
   git switch -c studio/password-help
   git status --short --branch
   ```

**It worked if Git shows `## studio/password-help` with no files below it.**
Run the rest of the commands from this folder.

## Build Studio and start a test network

1. Build the files the browser loads. Cargo is Rust's build tool. The
   [toolchain file](../../rust-toolchain.toml) tells rustup to get stable
   Rust, rustfmt, Clippy and both WebAssembly targets. `xtask` runs
   [Atoll's build tools](../../xtask/src/main.rs).

   The command can install or replace `wasm-bindgen` in `~/.cargo/bin`
   to match `Cargo.lock`.

   ```sh
   cargo xtask studio
   ```

   Look for `target/studio/index.html` in the output.
2. To try the game templates too, run `cargo xtask games`. It builds the
   games in `target/games`. You can skip this for the sign-in page.
3. Give `atoll up` an empty folder for its data. Stay in the repository
   and keep this terminal open. The variable `trial` holds the folder
   name. The `:?` stops the command if the name is missing.

   ```sh
   trial=$(mktemp -d "$HOME/atoll-first.XXXXXXXX")
   echo "$trial"
   cargo run --locked -p atoll -- up --data-dir "${trial:?}"
   ```

   `cargo run` builds and starts the program. `-p atoll` selects the
   package and `--locked` keeps the dependency versions in `Cargo.lock`.
   Cargo passes everything after `--` to Atoll. To build without starting,
   use `cargo build --locked -p atoll`. The first build downloads
   [server data](../../crates/atoll-server/README.md#build-inputs-and-offline-test).
4. Choose a password of at least 12 characters and repeat it. Wait for
   `Atoll is ready.` Open the Studio address printed in the terminal,
   normally `http://127.0.0.1:8080/`. Stay signed out.
5. On **Sign in**, expand **I forgot my password**.

**It worked if the help says “Ask somebody who runs this network for a new one.”**
Press Ctrl-C in the terminal and wait for Atoll to exit.

Keep `--data-dir` on every start. Omitting it opens `~/.atoll/control`.
To start empty again, repeat step 3, including `mktemp`. The old folder
stays where it was. If another network is running, choose
[free ports](troubleshooting.md#startup-and-ports) too.

## Change the sentence

1. A crate is a Rust library or program. Search the Studio crate for
   the words you saw in the browser.

   ```sh
   git grep -F 'Ask somebody who runs this network' -- crates/atoll-studio
   ```

   Both matches are in [`crates/atoll-studio/src/auth.rs`](../../crates/atoll-studio/src/auth.rs).
   The first draws the form. The second checks its wording.
2. In `SignIn`, change “a new one” to “a new password” and make the
   sentence match this example.
   Keep the space after `run`. Leave the test alone for now.

   ```rust
   summary { "I forgot my password" }
   p { "Ask the person who runs this network for a new password. If that is you, run "
       code { "atoll auth reset-password" } " on the machine." }
   ```

3. Rebuild Studio and restart Atoll in the same terminal.

   ```sh
   cargo xtask studio
   cargo run --locked -p atoll -- up --data-dir "${trial:?}"
   ```

4. Reload the page. Tab to **I forgot my password** and press Enter.
   Try a narrow window and the reduced motion setting too.

**It worked if the first sentence ends with “for a new password.”**
If you still see “a new one”, check that the build succeeded and that you
restarted Atoll after it finished. [Atoll reads the files at startup](../../crates/atoll/src/studio.rs).
Press Ctrl-C and wait for the terminal prompt.

### What to rebuild

Use this table for a normal build from source. For each restart, use the
same `cargo run` command above. It rebuilds changed dependencies as needed.

| You changed | Run |
| --- | --- |
| Text or layout in `atoll-studio`, or a shared control in `atoll-ui` | `cargo xtask studio`, restart Atoll and reload the page. |
| [Design tokens](../style-guide/README.md#applying-the-tokens) in `design/tokens.json` | `cargo xtask tokens`, then follow the Studio row. |
| An [example game](../../crates/atoll-game-sdk/examples/) used by a template | `cargo xtask games`, then make a new game in Studio. [Atoll reads the game files](../../crates/atoll/src/games/mod.rs) without a restart. |
| The starter source copied by [`atoll game new`](../../crates/atoll/src/games/project.rs) | `cargo build --locked -p atoll`, then create another project with that build. |
| The command line, API or server code used by `atoll up` | Restart with `cargo run`. The [lobby uses the same executable](../../crates/atoll-server/README.md#managed-launch). |
| The [standalone server](../../crates/atoll-server/README.md#run-locally) | `cargo build --locked -p atoll-server`. There is no `cargo xtask server`. |
| Rust code shared by the browser and the server | Rebuild Studio, restart with `cargo run` and reload the page. |
| Only a Rust test | Run that test. |
| The guide | `cargo xtask docs` builds the book and checks links. |

The [build script](../../crates/atoll/build.rs) can also put Studio and
games inside the executable. If you enabled `embed-studio` or `embed-games`,
rebuild the corresponding files first, then rebuild with the same features.

## Watch the test fail and fix it

1. Give Cargo part of the test name to run a single test.

   ```sh
   cargo test --locked -p atoll-studio entry_says_where_the_password_comes_from
   ```

   The filter saves time running tests. Cargo still builds the test
   program. On one Mac with some dependencies already built, that took
   7 minutes 40 seconds. The test itself took 0.12 seconds.

   Look for `auth::tests::entry_says_where_the_password_comes_from_and_has_a_single_login_form`.
   It draws the sign-in form as HTML without a browser. It still looks for
   the old sentence, so you should see this failure.

   ```text
   assertion failed: html.contains("Ask somebody who runs this network for a new one.")
   ```

2. Check that the new sentence still tells someone how to get a password.
   In the same file, change the middle of these three assertions. Keep
   the checks for the heading and command.

   ```rust
   assert!(html.contains("<summary>I forgot my password</summary>"));
   assert!(html.contains("Ask the person who runs this network for a new password."));
   assert!(html.contains("atoll auth reset-password"));
   ```

3. Run the same test command again. Look for `1 passed`. If you see
   `running 0 tests`, check the spelling of the filter.
4. Format the crate, check formatting across the repository, then check
   the code on your computer and for the browser. Clippy flags common Rust
   mistakes. Here a warning fails the check.

   ```sh
   cargo fmt -p atoll-studio
   cargo fmt --all --check
   cargo check --locked -p atoll-studio
   cargo clippy --locked -p atoll-studio --all-targets -- -D warnings
   cargo check --locked --target wasm32-unknown-unknown -p atoll-studio
   ```

**It worked if the test passes and all five commands succeed.**
The last command checks the browser code without updating `target/studio`.

## Send a pull request

1. Before sending a real change, run the [whole crate's tests](test-a-change.md)
   and the test that compares Studio's pages with the ones Atoll serves.

   ```sh
   cargo test --locked -p atoll-studio
   cargo test --locked -p atoll --test studio
   ```

2. Check the diff. Expect two changed lines in `auth.rs`. Keep one concern
   per commit, including its test.

   ```sh
   git diff -- crates/atoll-studio/src/auth.rs
   git add crates/atoll-studio/src/auth.rs
   git commit -m "Clarify what to ask for on the Studio sign-in page"
   ```

3. If you're practicing, stop here. For a change you want to propose,
   push your branch to your fork.

   ```sh
   git push -u origin studio/password-help
   ```

4. On GitHub, choose **Compare & pull request**. Check that the base is
   Atoll's `main` and the changes come from your branch. In the
   [pull request form](../../.github/pull_request_template.md), explain
   why “a new password” is clearer than “a new one”. Tell the reviewer
   where to click, list the checks and results, and say what you couldn't
   try. Link the issue if there is one. Choose **Create pull request**.
5. Look under **Checks**. For this Rust file alone, GitHub runs **Classify
   changes** and **Fast checks**. They check formatting, dependency licenses,
   Clippy, tests, browser and game targets, and Rust documentation.
   **Engine** skips this change, which is why you ran the host test locally.
   The [workflow](../../.github/workflows/ci.yml) allows 60 minutes for
   **Fast checks** before it times out. See [CI](../development/ci.md) for
   which jobs run on other changes.

**It worked if the pull request shows your change and the checks pass.**
The [maintainer](../../CONTRIBUTING.md#send-a-pull-request) reviews scope,
behavior, tests, compatibility and licensing. Push any follow-up commits
to the same branch.

## Save time and disk space

Use `-p` to build the package you're working on and its dependencies.
While editing the form, repeat the filtered test. Run `cargo xtask studio`
when you're ready to check the page in a browser.

Keep the same checkout and reuse `CARGO_TARGET_DIR` if it's set. Studio
and the game templates still go into this checkout's `target/` folder.
To free space, `cargo clean -p atoll-studio` removes Cargo's build files
for this package. The next build has to make them again.

After stopping Atoll, you can delete the trial folder you printed earlier
if you no longer want that network. You can also remove generated files in
`target/studio` and `target/games` and rebuild them with the commands
above. Keep the [cached server data](../../crates/atoll-server/README.md#build-inputs-and-offline-test)
intact for offline builds.
