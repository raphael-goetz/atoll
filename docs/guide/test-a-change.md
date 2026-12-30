# Test a change

You'll check that Parkour accepts 16 players, refuses 17 and shows the
right limit in Studio.

**You need** [Rust and a copy of Atoll](first-change.md). Run commands
from the repository root. Bot and network tests need the
[server build inputs](../../crates/atoll-server/README.md#build-inputs-and-offline-test).

After compilation, the template tests took about four seconds.
A network test can take minutes.

## Choose a test

If Parkour accepts 17, test the rule. If it refuses 17 but Studio
offers 17, test the page.

| What changed | Where to look | Try an existing test |
| --- | --- | --- |
| A rule in one crate | [Beside the rule](../../crates/atoll-ops/src/games/template/ghost/bots.rs) | `cargo test -p atoll-ops --lib games::template::` |
| An operation or permission | [Registry tests](../../crates/atoll-ops/tests/all/registry.rs) | `cargo test -p atoll-ops --test all registry::` |
| An HTTP answer | [Router tests](../../crates/atoll-api/tests/all/operations.rs) | `cargo test -p atoll-api --test all discover_and_call_system_info` |
| A Studio page | [Games route](../../crates/atoll-studio/src/route_tests/games.rs) | `cargo test -p atoll-studio the_gallery_leads` |
| A game event | [SDK tests](../../crates/atoll-game-sdk/src/play.rs) | `cargo test -p atoll-game-sdk --lib play::tests::` |
| What players see in the world | [Test bots](../../crates/atoll-testkit/tests/all/embedded.rs) | `cargo test -p atoll-testkit --test all ten_block_walk` |
| The whole network on Unix | [Process tests](../../crates/atoll/tests/up.rs) | `cargo test -p atoll --test up one_installation_serves` |

1. Run one command. `--lib` selects library tests. `--test all` selects
   the program in `tests/all/main.rs`. The last word filters by test name.
2. If you see only `running 0 tests`, replace the filter with `-- --list`
   and copy a name.

**It worked if you see your test's name and `ok`.**

## Check both sides of the player limit

1. Find the player limit in `Template::resolve` in [template.rs](../../crates/atoll-ops/src/games/template.rs).
2. Append this unit test after `kit_spec`. It uses the parent module's types.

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

1. Find [`ListTemplates`](../../crates/atoll-ops/src/games/operations.rs).
   Call it through the registry to check permissions.
2. Append this test to [registry.rs](../../crates/atoll-ops/tests/all/registry.rs).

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
4. For writes, follow `plans_are_bound_to_actor_scope_input_and_current_grants`.
   Try a dry run, plan the change and revoke access before applying.
   Check that nothing changed.

**It worked if `listing_templates_needs_content_read` finds Parkour for the
reader and refuses the guest.** Use `send` in the router tests for HTTP status and JSON.

## Press a button in Studio

1. In [games.rs](../../crates/atoll-studio/src/route_tests/games.rs), copy
   `the_gallery_leads_to_three_decisions_and_keeps_the_name_when_going_back`
   from `#[tokio::test]` up to but excluding `interact(&mut dom, "game-new", None);`.
   Name it `parkour_opens_the_name_step`. This opens Games with a local API.
2. Finish the copy below. [`interact`](../../crates/atoll-studio/src/route_tests.rs)
   clicks by ID, `press` by label. `settle` waits for the page to change.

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

## Send a game event without a server

1. In [the game SDK's play.rs](../../crates/atoll-game-sdk/src/play.rs),
   find `trial` in `mod tests`. Its `MockGame` records requests to the server.
2. Add this test after `trial`. Each `take()` returns and clears the list.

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

**It worked if `only_the_hit_player_sees_the_damage` passes.** Only player 3
should see `-4` above the hotbar. The mock can't check delivery.

## Check what reaches another player

1. In [embedded.rs](../../crates/atoll-testkit/tests/all/embedded.rs), add
   this beside `another_bot_receives_chat`. A bot plays without a screen.
   `scenario` runs an offline server.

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
3. Follow [`Template::scenario_for`](../../crates/atoll-ops/src/games/template.rs).
   Parkour bots visit each checkpoint. The [project test](../../crates/atoll/tests/games.rs)
   moves the finish without changing the route.
   Run `cargo test -p atoll --test games a_project_plays_its_suite`.

**It worked if the friend received the chat event and the suite caught the broken finish.**

## Review a changed snapshot

1. A snapshot saves expected output in Git. For `OpenAPI drift`, review the
   operation first. Update only the file you meant to change.

| Output | Command to write it |
| --- | --- |
| [API document](../../crates/atoll-api/tests/openapi.rs) | `ATOLL_BLESS_OPENAPI=1 cargo test -p atoll-api --test openapi openapi_snapshot` |
| [Content schemas](../../crates/atoll-content/tests/schemas.rs) | `ATOLL_BLESS_CONTENT=1 cargo test -p atoll-content --test schemas` |
| [Item defaults](../../crates/atoll-content/tests/all/materials.rs) | `ATOLL_BLESS_MATERIALS=1 cargo test -p atoll-content --test all materials::` |
| [Component HTML](../../crates/atoll-ui/tests/ssr.rs) | `ATOLL_UPDATE_SNAPSHOTS=1 cargo test -p atoll-ui --test ssr` |
| [Style sheet](../../design/tokens.css) | Edit [tokens.json](../../design/tokens.json), then run `cargo xtask tokens` |
| [Font widths](../../crates/atoll-content/data/README.md#reproduce-the-measurements) | Set `ATOLL_FONT_ASSETS` to the folder of extracted files first or the check silently skips. Run `ATOLL_BLESS_FONT=1 cargo test -p atoll-content --lib measured_font_matches_vanilla`. |

2. Run `git diff -- docs/api/openapi.json` or use the path of your snapshot.
   Look for newly required fields, changed permissions or missing button labels.
3. Repeat without the update variable. For CSS use `cargo xtask tokens --check`.
   For [packs](../../crates/atoll-pack/tests/all/compiler.rs), compare `inspect`
   with [compiler.json](../../crates/atoll-pack/tests/fixtures/compiler.json)
   and update affected files and hashes by hand.

**It worked if the comparison passes and you can explain every change.**

## Read a red job on a pull request

1. Open **Checks**, the red job and the first failing step. Copy the
   command and find the first error or failing test. See [CI](../development/ci.md)
   for **Classify changes**, **Fast checks** and **Engine**.
   For [Book](../../.github/workflows/docs.yml), run `cargo xtask docs`.
   For a new Studio URL, run `cargo test -p atoll --test studio` locally.
2. Repeat a failing test alone. For example, run
   `cargo test -p atoll-api --test all operations::discover_and_call_system_info -- --exact --nocapture`.
3. If it passes, repeat the group. Parallel tests need separate data and
   ports. Wait for a state with a deadline, like `wait_for` above. A fixed
   sleep or retry count can fail on a slow machine.
4. Compare with the base revision. Trace failures unique to your branch.
   Report existing failures separately. Include the revision, command,
   first failure and rerun result even if the rerun passed.

**It worked if you can reproduce the failure or describe when it comes and goes.**

## Next

[Add a game template](add-a-template.md) and give the bots a new course to try.
