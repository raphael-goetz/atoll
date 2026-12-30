# Add a game template

You'll turn Parkour into **Sprint**, a new template in **Games → New game**.
If you fall, you start the run over.

**You need** [Rust and a copy of Atoll](first-change.md) with
[`wasm32-wasip2`](../../rust-toolchain.toml). Work from the repository root.
Use a test network for the last step.

## Do you need a template?

| What you want | Where to start |
| --- | --- |
| Different numbers or another map | [Change the rules in Studio](make-a-game.md#change-the-rules-later). |
| New rules for your network | [Write a game in Rust and upload it](game-rules.md). |
| A choice that ships with Atoll | Follow this page and rebuild Atoll. |

## 1. Copy Parkour

Start with [Parkour in the game SDK](../../crates/atoll-game-sdk/examples/parkour.rs).

```sh
cp crates/atoll-game-sdk/examples/parkour.rs crates/atoll-game-sdk/examples/sprint.rs
```

Rename `Parkour` to `Sprint` throughout the copy, including in `export_game!`.
In `Sprint::step`, replace `let back = reached` through the end of `ctx.send`.
Keep the `runner.run` below it.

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

Leave the start zone to race again. The round clock keeps going.
Update the opening comment and remove `{n}` from the description of `text.fall`.
Add this after Parkour in [Cargo.toml](../../crates/atoll-game-sdk/Cargo.toml)
or Cargo looks for a `main` function.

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
| `enum Template` | `Sprint,` after `GhostHouse,` with a `///` comment about falls. |
| `Template::ALL` | Append `Self::Sprint` so Studio and `atoll game new` find it. Use `[Self; 5]`. Keep Ghost House at index 3. |
| `name` | `Self::Sprint => "sprint",` |
| First match in `info` | `Self::Sprint => ("Sprint", "Race to the finish without falling."),` |

In `numbers`, change `Self::Parkour =>` to `Self::Parkour | Self::Sprint =>`.
Replace the `runs` entry. The tuple gives the minimum, maximum and default.

```rust
number("runs", Objective, "Runs per player",
    (1, 10, if self == Self::Sprint { 1 } else { 2 })),
```

Under **Rules**, **Runs per player** counts completed runs. Keep Parkour's
`time_limit` and `progress`. [Studio](../../crates/atoll-studio/src/games/duration.rs)
shows those times as 10 minutes and 1 second.

Share Parkour's arms in `phases` and `capabilities` too. Leave `has_teams`
and `kits` alone. A missing permission can cause `HostError::Denied`.
If Rust reports `non-exhaustive patterns`, check the matches in steps 3 and 4.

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
`world` builds the course from these markers. There's no map file to copy.

Move platforms under **Rules → More rules → Map markers**. Keep spawns on
the start floor. Number up to 16 checkpoints from 1 without gaps. To change
the defaults, give Sprint its own arm in `info`. For different blocks,
split the second match in `world`.

If you see `this template has no such marker`, check `resolve`.

**It worked if `guest_settings` turns `spawn_1` into `spawn`, `checkpoint_1` into
`checkpoint.1` and sets `fall_y` to 61 for this course.**

## 4. Make a bot win and fall

In `scenario_for`, add this arm before Parkour. Keep its winning route
through every checkpoint. Change what happens on the second try.

```rust
Self::Sprint => {
    let mut race = Self::Parkour.scenario_for(settings, seed, map)?;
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

The bot falls after checkpoint one, reaches it again and lets time run out.
[`Hear`](game-rules.md#write-a-bot-script) waits for matching text. Change
the messages and script together. Keep the fall below `fall_y` and leave
time for every run. Each path allows 256 steps.

If **Playability** says `nobody won`, check the route and clock.
[The test](../../crates/atoll/src/games/probe.rs) also fails on unfinished
steps or timers that outlive the round.

**It worked if the bot wins in simulation and on the test server, the second
simulation ends without a winner and both simulations replay identically.**

## 5. Ship the game and its source

| Where | What to add | If you miss it |
| --- | --- | --- |
| [`TEMPLATES`](../../xtask/src/games.rs) | Append `"sprint"` after `"ghost-house"`. Use `[&str; 5]`. | `This build carries no game templates` |
| [build.rs](../../crates/atoll/build.rs) | Append `"sprint"` in the `embed-games` loop. | `A game template is damaged` in an archive. |
| [`create`](../../crates/atoll/src/games/project.rs) | After Parkour add `Template::Sprint => include_str!("../../../atoll-game-sdk/examples/sprint.rs"),` | Rust reports a missing arm. |
| [assets.toml](../../packaging/assets.toml) | Append `"sprint.wasm"` to the `game-components` patterns. | [`the_repository_inventory_covers_the_layout_and_lists_open_reviews`](../../xtask/src/inventory.rs) reports `sprint.wasm (no entry in packaging/assets.toml)`. |

For optional sounds and pictures, follow the
[Ghost House bundle](../../crates/atoll-game-sdk/examples/ghost-house/look/README.md#use-in-a-release)
in `examples/sprint/look/`. Include `entries.json`, origin, license and inventory notices.

**It worked if step 8 puts `export_game!(Sprint)` in `../race/src/lib.rs` and the fall test in `../race/game.json`.**

## 6. Put Sprint in Studio

1. In [`place`](../../crates/atoll-studio/src/games.rs) insert `"sprint" => 1,` after Parkour.
   Raise the remaining ranks by one, including `_`.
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
   Check the clock and report text by hand. Tests miss those details.

**It worked if Sprint is second, Parkour stays selected and the test report explains the fall.**

## 7. Check the lists

| Test | What to add |
| --- | --- |
| [`every_template_makes_a_definition_without_problems`](../../crates/atoll-ops/tests/all/games.rs) | After the `fall_y` check, add the assertions below. |
| [`a_new_game_starts_with_the_template_for_one_and_ends_with_the_example`](../../crates/atoll-studio/src/games/tests.rs) | Add `"sprint"` at the end of `names` and second in `order`. |
| [`the_gallery_leads_to_three_decisions_and_keeps_the_name_when_going_back`](../../crates/atoll-studio/src/route_tests/games.rs) | Insert `("Sprint", false),` after `("Parkour", true),`. |
| [`different_templates_and_two_houses_have_distinct_fallback_pictures`](../../crates/atoll-studio/src/games/picture.rs) | Append `"sprint"` to the input for `drawings`. |
| [`the_four_templates_keep_their_declared_units_and_fractions`](../../crates/atoll-studio/src/games/duration.rs) | Drop `the_four_` and add `("progress", 20, "1 s"),`. |

```rust
let defaults = Template::Sprint.info().values;
assert_eq!(Template::Sprint.resolve(&defaults), Ok(defaults));
assert_eq!(trials[4].manifest.settings["runs"], "1");
```

In [the CLI test](../../crates/atoll/tests/games.rs) named in step 8, add
`let sprint = guests.parkour.with_file_name("sprint.wasm");` after `let guests = guests();`
and `("sprint", &sprint, "finish"),` after Parkour.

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

Look for `target/games/sprint.wasm` and `sprint.blake3`. Check that the
[OpenAPI diff](test-a-change.md#review-a-changed-snapshot) only adds Sprint.

[Rebuild Studio and start Atoll](first-change.md#build-studio-and-start-a-test-network).
Choose **Games → New game → Sprint** and [make a game](make-a-game.md#name-it-and-test-it).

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

## Next

[Give games a new ability](add-a-game-ability.md) to read a block's light level.
