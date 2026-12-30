# Add a game template

You'll add **Sprint** to Studio's **New game** dialog by copying Parkour and making a fall cancel the current run.

**You need** [Atoll's source and Rust](../../CONTRIBUTING.md#build-and-test) with the
[game target](../../rust-toolchain.toml) `wasm32-wasip2`. Work from the repository root.

## Do you need a template?

A template gives every network a starting point for a game. Adding one takes a new Atoll build.

| What you want | Where to start |
| --- | --- |
| Different numbers or another map | [Make a game in Studio](make-a-game.md) and move the markers that shape its map. |
| Your own rules for your network | [Write a game in Rust and upload it](game-rules.md) without changing Atoll. |
| A choice that ships with Atoll | Follow this page. |

A template pairs a compiled game (a WebAssembly component) with a form for numbers,
teams, kits and rewards. It builds a map from named places and tells bots how to play.
Studio needs a picture and a test report. The guide needs a line on how to win.

## 1. Copy Parkour

Copy [Parkour](../../crates/atoll-game-sdk/examples/parkour.rs) in the game SDK, the Rust crate for game authors.

```sh
cp crates/atoll-game-sdk/examples/parkour.rs crates/atoll-game-sdk/examples/sprint.rs
```

In the copy, rename `Parkour` to `Sprint` throughout, including in `export_game!`.
In `Sprint::step`, after counting the fall, replace the lines from `let back = reached`
through the end of `ctx.send`. Keep the `runner.run` expression below them.

```rust
if let Err(error) = ctx.teleport(player, self.spawn) {
    ctx.log(&format!("teleport refused: {}", error_name(error)));
} else {
    runner.run = Run::Unarmed;
    let message = text(ctx, "text.fall", "run canceled", &[]);
    if let Err(error) = ctx.send(player, &message) {
        ctx.log(&format!("message refused: {}", error_name(error)));
    }
}
```

Leaving the start zone begins a fresh run. The round clock keeps going. Update the opening
comment and drop `{n}` from the description of `text.fall`. Add this after Parkour in
the [SDK manifest](../../crates/atoll-game-sdk/Cargo.toml) or Cargo looks for a `main` function.

```toml
[[example]]
name = "sprint"
crate-type = ["cdylib"]
```

```sh
cargo build --locked -p atoll-game-sdk --example sprint --target wasm32-wasip2
```

**It worked if Cargo writes `sprint.wasm` under `wasm32-wasip2/debug/examples` in the build folder.**

## 2. Add Sprint to the form

Work in [template.rs](../../crates/atoll-ops/src/games/template.rs) through step 4. Studio calls
[`game.template.list`](../../crates/atoll-ops/src/games/operations.rs) to get the form and `game.scaffold` to make the game.

| Where | What to add |
| --- | --- |
| `enum Template` | Add `Sprint,` after `GhostHouse,` with a `///` comment explaining the rule. |
| `Template::ALL` | Append `Self::Sprint`. Use `[Self; 5]`. The tests expect Ghost House at index 3. |
| `name` | `Self::Sprint => "sprint",` |
| First match in `info` | `Self::Sprint => ("Sprint", "Race without falling or start your run over."),` Studio shows the first sentence. |

In `numbers`, change `Self::Parkour =>` to `Self::Parkour | Self::Sprint =>`.
Replace the `runs` entry. The tuple gives the minimum, maximum and default.

```rust
number("runs", Objective, "Runs per player",
    (1, 10, if self == Self::Sprint { 1 } else { 2 })),
```

| Saved name | Allowed values and Sprint default | What you see under **Rules** |
| --- | --- | --- |
| `runs` | 1 to 10, default 1 | **Runs per player** counts completed runs. |
| `time_limit` | 200 to 72,000 ticks, default 12,000 | **Time on the course** starts at 10 min. |
| `progress` | 0 to 1,200 ticks, default 20 | **More rules → Time between clock updates** starts at 1 s. Zero turns updates off. |

The group (`Phase` or `Objective`) chooses the section. [`Unit::at`](../../crates/atoll-studio/src/games/duration.rs) recognizes times
by name (20 ticks per second). [`rare`](../../crates/atoll-studio/src/games/rules.rs) puts new names under **More rules**.
When [building the game definition](../../crates/atoll-ops/src/games/definition.rs), `settings` saves integers
with limits. `guest_settings` turns them into strings for `Game::new`.

Leave `has_teams` and `kits` alone. Sprint gets eight places, no teams, no starting
equipment and a ten-token `win` reward. Servers don't pay out rewards. Share Parkour's
arms in `phases` (waiting, running, finished) and `capabilities` (messages, teleport,
stats, results and positions). A missing permission can cause `HostError::Denied`.

Without Sprint in `ALL`, both `game.template.list` and `atoll game new` skip it.
Rust reports `non-exhaustive patterns` until you finish the match arms.
**It worked if Sprint defaults to one run and Parkour still defaults to two.**

## 3. Give the race a map

Use `Self::Parkour | Self::Sprint` in the second match in `info`, in `places`, in both
matches in `world` and in `guest_settings`. In `check_markers` use
`Template::Parkour | Template::Sprint`. In `resolve`, replace the `is_zone` test.

```rust
let is_zone = zones.contains(&name.as_str())
    || (matches!(self, Self::Parkour | Self::Sprint) && checkpoint(name).is_some());
```

A marker names a point (`spawn`) or a box (`start`, checkpoints and `finish`).
`("checkpoint_1".to_owned(), zone([10, 64, 0], [12, 68, 2]))` puts iron at
height 63, one block below the lower corner. `world` lays stone under the start,
oak steps between boxes and gold under the finish. `stage` saves the generated world.
There's no map file to copy. Changing the seed alone won't move this course.

Move platforms under **Rules → More rules → Map markers**. For Sprint's own defaults,
give it a separate arm in `info`. For different blocks, split its arm in the second match in `world`.
Keep all spawns on the start floor and number up to 16 checkpoints from 1 without gaps.

Missing the change in `resolve` gives `this template has no such marker` on submit.
**It worked if `guest_settings` turns `spawn_1` into `spawn`, `checkpoint_1` into
`checkpoint.1` and sets `fall_y` to 61 for this course.**

## 4. Make a bot win and fall

In `scenario_for`, add this arm before Parkour. Reuse its winning route.
One bot crosses every checkpoint in order and finishes as many runs as the
form asks for. `Expect::Winner { name: None }` accepts any winner.

```rust
Self::Sprint => {
    let mut race = Self::Parkour.scenario_for(settings, seed);
    let walk = || all(Act::Walk { to: place("checkpoint.1") });
    let hear = |s: &str| all(Act::Hear { text: s.into() });
    race.failure = vec![
        hear("go when ready"), walk(), hear("checkpoint 1 at"),
        all(Act::Walk { to: Place {
            setting: "checkpoint.1".into(), offset: [0.0, -8.0, 12.0],
        }}),
        hear("run canceled"), walk(), hear("run started"), hear("checkpoint 1 at"),
    ];
    race
}
```

In the second round the bot falls after checkpoint one, reaches it again
and lets time run out. [`Hear`](game-rules.md#write-a-bot-script) waits for
matching text after the last match. Change the messages and the script together.
If you raise a platform, keep the fall below `fall_y`. Leave time for every run.
Ten runs with 16 checkpoints exceed the limit of 256 steps per path.

A game can pass **Startup** and fail **Playability** with `nobody won`.
[The test](../../crates/atoll/src/games/probe.rs) also fails if steps remain or a timer outlives its round.
Publishing requires [all five checks](make-a-game.md#the-five-levels) for that version.
**It worked if the bot wins in simulation and on the test server, the second
simulation ends without a winner and both simulations replay identically.**

## 5. Ship the game and its source

| Where | What to add | If you miss it |
| --- | --- | --- |
| [`TEMPLATES`](../../xtask/src/games.rs) | Append `"sprint"` after `"ghost-house"`. Use `[&str; 5]`. | A fresh source build says `This build carries no game templates` when you make Sprint. |
| [build.rs](../../crates/atoll/build.rs) | Append `"sprint"` in the `embed-games` loop. | An archive says `A game template is damaged`. |
| [`create`](../../crates/atoll/src/games/project.rs) | After Parkour add `Template::Sprint => include_str!("../../../atoll-game-sdk/examples/sprint.rs"),` | Rust catches a missing arm. Check that the starter contains Sprint's source. |
| [assets.toml](../../packaging/assets.toml) | Append `"sprint.wasm"` to the `game-components` patterns. | [`the_repository_inventory_covers_the_layout_and_lists_open_reviews`](../../xtask/src/inventory.rs) reports `sprint.wasm (no entry in packaging/assets.toml)`. |

Sprint needs no extra files. For custom sounds or pictures, follow the
[Ghost House bundle](../../crates/atoll-game-sdk/examples/ghost-house/look/README.md#use-in-a-release)
in `examples/sprint/look/`. Without `entries.json` Atoll skips the bundle.
Keep the origin and license with the files and update the inventory notices.

**It worked if step 8 puts `export_game!(Sprint)` in `../race/src/lib.rs` and the fall test in `../race/game.json`.**

## 6. Put Sprint in Studio

1. In [`place`](../../crates/atoll-studio/src/games.rs) insert `"sprint" => 1,` after Parkour.
   Raise the remaining ranks by one, including `_`. Otherwise Sprint follows Ring.
2. In [`Art`](../../crates/atoll-studio/src/games/picture.rs), add two arrows
   and a flag before `"ghost-house"`. The fallback shows Parkour's steps.

   ```rust
   "sprint" => rsx! {
       path { fill:"var(--art-sea)", d:"M0 25h64v9H0z" }
       path { fill:"var(--art-mint)", d:"M9 10h7l7 7-7 7H9l7-7zM22 10h7l7 7-7 7h-7l7-7z" }
       path { fill:"var(--art-sun)", d:"M46 7h11v6h-9v12h-2z" }
   },
   ```

3. In [story.rs](../../crates/atoll-studio/src/games/story.rs), replace
   `"parkour"` with `"parkour" | "sprint"` in `failure` and the winning arm
   of `stories`. Before `("parkour", "nobody")` add the second round.

   ```rust
   ("sprint", "nobody") if !author && events.iter().any(|m| {
       m.part == "failure" && m.text.contains("run canceled")
   }) => "The bot fell and had to start over".into(),
   ```

4. Add `"sprint" => "clock",` beside Parkour in [`Details::open`](../../crates/atoll-studio/src/kraken/editor/kinds/menu/games.rs).
   The [menu editor](../../crates/atoll-studio/src/kraken/editor/kinds/grid.rs) already draws a clock.
   No test catches generic report text or a lobby menu that falls back to paper.

**It worked if Sprint is second, Parkour stays selected and the test report explains the fall.**

## 7. Check the lists

| Test | What to add |
| --- | --- |
| [`every_template_makes_a_definition_without_problems`](../../crates/atoll-ops/tests/all/games.rs) | After the `fall_y` check, add the assertions below. The test counts `ALL` and uses a fake result. |
| [`a_new_game_starts_with_the_template_for_one_and_ends_with_the_example`](../../crates/atoll-studio/src/games/tests.rs) | Add `"sprint"` at the end of `names` and second in `order`. |
| [`the_gallery_leads_to_three_decisions_and_keeps_the_name_when_going_back`](../../crates/atoll-studio/src/route_tests/games.rs) | Insert `("Sprint", false),` after `("Parkour", true),`. If `left == right` fails, compare the card names and their order. |
| [`different_templates_and_two_houses_have_distinct_fallback_pictures`](../../crates/atoll-studio/src/games/picture.rs) | Append `"sprint"` to the input for `drawings` to catch a repeated picture. |
| [`the_four_templates_keep_their_declared_units_and_fractions`](../../crates/atoll-studio/src/games/duration.rs) | Drop `the_four_` and add `("progress", 20, "1 s"),`. This checks units only. |

```rust
let defaults = Template::Sprint.info().values;
assert_eq!(Template::Sprint.resolve(&defaults), Ok(defaults));
assert_eq!(trials[4].manifest.settings["runs"], "1");
```

In [the CLI test](../../crates/atoll/tests/games.rs) named in step 8, add
`let sprint = guests.parkour.with_file_name("sprint.wasm");` after `let guests = guests();`
and `("sprint", &sprint, "finish"),` after Parkour. Otherwise the test skips Sprint.
**It worked if the CLI test plays Sprint, then rejects an unreachable finish.**

## 8. Try it

Use a new folder for the starter. The CLI test starts a temporary game server.

```sh
cargo xtask games
cargo run --locked -p atoll -- game new ../race --template sprint
cargo test --locked -p atoll-ops -p xtask -- every_template a_game_that_cannot_be_won the_repository_inventory
cargo test --locked -p atoll-studio games::
cargo test --locked -p atoll --test games a_project_plays_its_suite_locally_and_a_broken_objective_fails_it
ATOLL_BLESS_OPENAPI=1 cargo test -p atoll-api --test openapi openapi_snapshot
```

Look for `target/games/sprint.wasm` and `sprint.blake3` beside it. The last command
updates [the OpenAPI snapshot](../api/openapi.json) to avoid `OpenAPI drift`.
Check that the diff only adds Sprint.

[Rebuild Studio and start Atoll](quickstart.md#start-from-source). Choose **Games → New game → Sprint**
and [make a game](make-a-game.md#name-it-and-test-it).

**It worked if the card says “1 to 16 players”, Rules shows one run and Studio says “Tests passed, ready to open”.**

## Before you open a pull request

- In [Make a game](make-a-game.md), add `| **Sprint** | Run the course as fast as you can. A fall cancels your run. |`
  after Parkour. Update its count and the [launch checklist](../launch-checklist.md#before-publishing-binaries) to five.
- Use your own names, sounds and pictures. Keep SDK examples under MIT OR Apache-2.0.
- After committing the example, review the [source inventory](../development/ci.md#build-a-release-archive).
  Record the tree ID from `git ls-tree HEAD -- crates/atoll-game-sdk/examples` under
  `sdk-examples`. Commit that change too. `cargo xtask source-inventory` checks
  the committed files and reports `source entry … changed` for an old ID.
- Run the [contribution checks](../../CONTRIBUTING.md#build-and-test) and `cargo xtask docs`.
