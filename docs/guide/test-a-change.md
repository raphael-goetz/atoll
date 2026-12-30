# Test a change

You'll test Parkour's player limit in Rust and check what Studio tells a game creator.

**You need** a [source checkout and Rust](first-change.md). Run commands
from the repository root. For bots and network tests, check the
[server build inputs](../../crates/atoll-server/README.md#build-inputs-and-offline-test).

## Choose the smallest test that can see the problem

If Parkour accepts 17 players, start with the rule. If it refuses 17 but
Studio offers 17, start with the page. An **operation** is a named action
that Studio, the CLI, HTTP and MCP tools share. Its registry checks permissions.

| What changed | Where to look | Try an existing test | Time after compiling |
| --- | --- | --- | --- |
| A rule in one crate | [Beside the rule](../../crates/atoll-ops/src/games/template/ghost/bots.rs) | `cargo test -p atoll-ops --lib games::template::` | About 4 seconds for the group |
| An operation or permission | [Registry tests](../../crates/atoll-ops/tests/all/registry.rs) | `cargo test -p atoll-ops --test all registry::` | About 0.1 seconds for the group |
| An HTTP answer | [Router tests](../../crates/atoll-api/tests/all/operations.rs) | `cargo test -p atoll-api --test all discover_and_call_system_info` | About 0.4 seconds |
| A Studio page | [Games route](../../crates/atoll-studio/src/route_tests/games.rs) | `cargo test -p atoll-studio the_gallery_leads` | Allow seconds for local HTTP and rendering |
| A game event | [SDK tests](../../crates/atoll-game-sdk/src/play.rs) | `cargo test -p atoll-game-sdk --lib play::tests::` | Under 0.01 seconds for the group |
| What players see in the world | [Java bots](../../crates/atoll-testkit/tests/all/embedded.rs) | `cargo test -p atoll-testkit --test all ten_block_walk` | Allow seconds for the server and bots to start |
| The whole network on Unix | [Process tests](../../crates/atoll/tests/up.rs) | `cargo test -p atoll --test up one_installation_serves` | Allow minutes for startup, restart and lobby changes |

1. Pick a row. `-p` selects the package. `--lib` runs its library tests.
   `--test all` selects the integration test program in `tests/all/main.rs`.
   The last word matches part of a test's full name, including its modules.
2. Read the line ending in `... ok`. If you see only `running 0 tests`,
   replace the filter with `-- --list` and copy a name from that target.

**It worked if you see your test's name and `ok`.** The numbers are Cargo's test times
with the examples below. Allowances are estimates. The first build can take much longer.
For sustained load, see the [30-minute trials](../architecture/benchmarks.md#thirty-minutes).

## Check both sides of the player limit

1. Find the player limit in `Template::resolve` in [template.rs](../../crates/atoll-ops/src/games/template.rs).
2. Append this unit test after `kit_spec`. It reads the surrounding module through `super`.

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parkour_accepts_sixteen_players_but_refuses_seventeen() {
        let mut values = Values {
            players: Some(16),
            ..Values::default()
        };
        let game = Template::Parkour.resolve(&values).unwrap();
        assert_eq!(game.players, Some(16));

        values.players = Some(17);
        let issues = Template::Parkour.resolve(&values).unwrap_err();
        assert!(issues.iter().any(|issue| issue.path == "/values/players"));
    }
}
```

3. Run `cargo test -p atoll-ops --lib games::template::`. To run only your
   test, replace `games::template::` with `parkour_accepts_sixteen`.
   If `unwrap_err()` gets an `Ok` value, the rule accepted 17.

**It worked if `parkour_accepts_sixteen_players_but_refuses_seventeen` passes.**
It also checks which field Studio can mark as wrong.

## Check who can see Parkour

1. Find `ListTemplates` in [operations.rs](../../crates/atoll-ops/src/games/operations.rs).
   Calling its Rust method directly would skip the permission check.
2. Append this test to [registry.rs](../../crates/atoll-ops/tests/all/registry.rs). It already has the imports.

```rust
#[tokio::test]
async fn listing_templates_needs_content_read() {
    let registry = Registry::standard().unwrap();
    let name = "game.template.list";
    let reader = Context::new(Principal::new("reader", ["content.read"]));
    let guest = Context::new(Principal::new("guest", ["system.read"]));

    let list = registry
        .dispatch(&reader, name, Call::default())
        .await
        .unwrap();
    let templates = list.as_array().unwrap();
    assert!(templates.iter().any(|t| t["template"] == "parkour"));

    let error = registry
        .dispatch(&guest, name, Call::default())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
}
```

3. Run `cargo test -p atoll-ops --test all registry::`. A missing registration
   gives `NotFound`. A missing permission gives `Forbidden`.
4. For a write, follow `plans_are_bound_to_actor_scope_input_and_current_grants`
   in the same file. Check a dry run, make a plan, then take away permission
   before applying it. Check that the stored value stays put.

**It worked if `listing_templates_needs_content_read` finds Parkour for the
reader and refuses the guest.** For an HTTP status or JSON field, use
`send` in the router tests above. It sends a request in memory.

## Press a button in Studio

1. In [games.rs](../../crates/atoll-studio/src/route_tests/games.rs), copy
   `the_gallery_leads_to_three_decisions_and_keeps_the_name_when_going_back`
   from `#[tokio::test]` up to but excluding `interact(&mut dom, "game-new", None);`.
   Name the copy `parkour_opens_the_name_step`. It renders the Games route
   (the page for a URL) with a signed-in client and a temporary local API.
2. Finish the copy with these lines. The [route helpers](../../crates/atoll-studio/src/route_tests.rs)
   click by ID (`interact`) and wait for words (`settle`). `press` in `games.rs` clicks by label.

```rust
    interact(&mut dom, "game-new", None);
    let html = settle(&mut dom, "templates", |h| h.contains("Step 1 of 3")).await;
    assert!(html.split("</button>").any(|button| {
        button.contains("<strong>Parkour") && button.contains("1 to 16 players")
    }));
    press(&mut dom, "Parkour");
    press(&mut dom, "Next: name it");
    let html = settle(&mut dom, "name step", |h| h.contains("Step 2 of 3")).await;
    assert!(html.contains("What is it called?"));
    server.abort();
}
```

3. Run `cargo test -p atoll-studio parkour_opens_the_name_step`.
   `missing control game-new` points to the button ID. If the page never
   reaches the next step, `settle` prints the last words it saw.

**It worked if the page offers the player range and asks for a name.**
Check layout and keyboard use in a browser too.
See [Kraken in Studio](../development/kraken-studio.md#tests) for a longer edit.

## Send a game event without a server

1. Open [play.rs](../../crates/atoll-game-sdk/src/play.rs) in the game SDK, the library games use.
   Think of `Game::input` as a plugin event listener. In `mod tests`, `trial()`
   creates a `MockGame` that records what the game asks the server to do.
2. Add this test after `trial`. Each `take()` returns the actions so far
   and clears the list.

```rust
#[test]
fn only_the_hit_player_sees_the_damage() -> Result<(), String> {
    let mut game = trial()?;
    game.player_joined(Player {
        id: 3,
        name: "One".into(),
    });
    assert_eq!(game.mock().take(), [Action::LockSlot(3, 0, true)]);
    game.on_input(InputEvent::Hit(HitInfo {
        player: 3,
        attacker: None,
        damage: 4.0,
    }));
    assert_eq!(
        game.mock().take(),
        [Action::ActionBar(Some(3), "-4".into())]
    );
    Ok(())
}
```

3. Run `cargo test -p atoll-game-sdk --lib play::tests::`.

**It worked if `only_the_hit_player_sees_the_damage` passes.** The game
asked to show `-4` above player 3's hotbar. `None` would send it to everyone.
The mock can't tell whether the server allowed or delivered that request.

## Check what reaches another player

1. In [embedded.rs](../../crates/atoll-testkit/tests/all/embedded.rs), add
   this beside `another_bot_receives_chat`. A bot is a Java Edition client
   without a screen. `scenario` starts and stops an offline server.

```rust
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_runner_can_call_to_a_friend() -> Result {
    scenario(async |server| {
        let addr = server.local_addr();
        let a = Bot::connect(addr, BotOptions::named("Runner")).await?;
        let mut b = Bot::connect(addr, BotOptions::named("Friend")).await?;
        a.chat("At the finish").await?;
        b.wait_for(
            |e| matches!(e, BotEvent::Chat { text, .. } if text.contains("At the finish")),
            WAIT,
        ).await?;
        a.disconnect().await?;
        b.disconnect().await?;
        Ok(())
    }).await
}
```

2. Run `cargo test -p atoll-testkit --test all a_runner_can_call`.
   [run_scenario](../../crates/atoll-testkit/src/lib.rs) gives each test its own
   temporary folder. Binding to port 0 lets the OS pick a free local port.
3. For a template, follow `Template::scenario_for` in [template.rs](../../crates/atoll-ops/src/games/template.rs).
   Parkour bots walk to each checkpoint and listen for confirmation. The failure
   path goes off the course. The [project test](../../crates/atoll/tests/games.rs)
   moves the finish but keeps the bot walking to the old spot.
   Run `cargo test -p atoll --test games a_project_plays_its_suite`.

**It worked if the friend received the chat event and the suite caught the broken finish.**
For manual play, [start the bots](test-bots.md) and [look up commands and events](../development/test-bots.md).

## Review a changed snapshot

1. A snapshot is expected output saved in Git. If `openapi_snapshot` reports
   `OpenAPI drift`, check the operation first. Only regenerate the file you meant to change.

| Output | Command to write it |
| --- | --- |
| [API document](../../crates/atoll-api/tests/openapi.rs) | `ATOLL_BLESS_OPENAPI=1 cargo test -p atoll-api --test openapi openapi_snapshot` |
| [Content schemas](../../crates/atoll-content/tests/schemas.rs) | `ATOLL_BLESS_CONTENT=1 cargo test -p atoll-content --test schemas` |
| [Item defaults](../../crates/atoll-content/tests/all/materials.rs) | `ATOLL_BLESS_MATERIALS=1 cargo test -p atoll-content --test all materials::` |
| [Component HTML](../../crates/atoll-ui/tests/ssr.rs) | `ATOLL_UPDATE_SNAPSHOTS=1 cargo test -p atoll-ui --test ssr` |
| [Style sheet](../../design/tokens.css) | Edit [tokens.json](../../design/tokens.json), then run `cargo xtask tokens` |
| [Font widths](../../crates/atoll-content/data/README.md#reproduce-the-measurements) | Set `ATOLL_FONT_ASSETS` to the folder of extracted files first or the check silently skips. Run `ATOLL_BLESS_FONT=1 cargo test -p atoll-content --lib measured_font_matches_vanilla`. |

2. Run `git diff -- docs/api/openapi.json` or use the path of your snapshot.
   Check the removed (`-`) and added (`+`) lines. Did a field become required?
   Did `x-capability` change? Does a button still have an accessible name?
3. Repeat the test without the update variable. For CSS use `cargo xtask tokens --check`.
   The [pack test](../../crates/atoll-pack/tests/all/compiler.rs) has no update switch.
   Compare `inspect` with [compiler.json](../../crates/atoll-pack/tests/fixtures/compiler.json)
   and edit the affected files and archive hashes there by hand.

**It worked if the comparison passes and you can explain every change.**

## Read a red job on a pull request

| GitHub job | When it runs and what to repeat locally |
| --- | --- |
| Classify changes | Every pull request. Compares paths with the base in [ci.yml](../../.github/workflows/ci.yml). |
| Fast checks | Any change outside `docs/`, `design/` and Markdown. [Run formatting, dependency checks, Clippy, tests, WASM and rustdoc](../development/ci.md#fast-checks). |
| Engine | Root `Cargo.toml` or `Cargo.lock`, `vendor/`, `.github/workflows/ci.yml` or `crates/` except [five browser and site crates](../development/ci.md). Markdown is excluded. [Run the engine checks](../development/ci.md#engine). |
| [Book](../../.github/workflows/docs.yml) | Markdown, `docs/`, `xtask/`, `packaging/` or `.github/workflows/docs.yml`. Run `cargo xtask docs`. |

Studio alone skips Engine. For a new URL, run `cargo test -p atoll --test studio` to check the host.

1. Open **Checks**, the red job and the first failing step. Copy its command
   and find the first compiler error or the test name above the panic.
2. Even if you didn't touch that file, rerun the test alone. For example,
   `cargo test -p atoll-api --test all operations::discover_and_call_system_info -- --exact --nocapture`.
3. If it passes alone, rerun the original group. Tests run in parallel.
   Give each its own data and port. Keep calls local. Let tests run in any order.
   On a slow two-core machine, wait for a state with a deadline, like
   `wait_for` above. A sleep or a fixed number of tries can end too early.
4. Compare with the base revision under the same conditions. If only your
   branch fails, follow the shared code back to your change. If both fail,
   report the existing failure separately. Include the revision, command,
   first failure and rerun result even if the rerun passed.

**It worked if you can reproduce the failure or describe when it comes and goes.**
