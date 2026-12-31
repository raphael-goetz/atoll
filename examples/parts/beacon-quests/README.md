# Beacon Quests

Accept **Light the beacon** in the lobby, win on the Lighthouse arena, then
return to the beacon for ten tokens. The folder contains the quest and place
types, a player progress record, a Rust service, three Studio views, the
quest list that players open and the recipes that connect them.

Run `atoll part check beacon-quests` from the directory above this one.
It lists what your host supports. A successful check alone cannot start a quest.

## Change a quest

1. Open [the sample](tests/lighthouse.json). Replace the fixture IDs with
   your arena, lobby, beacon place and reviewed reward. A place pairs a map
   with a marker. Keep each step's ID when you reorder it.
2. Keep one or more wins followed by a return. Change the
   [qualification recipe](recipes/qualify.json) to replace what counts as
   a win. The surrounding [advance recipe](recipes/advance.json) accepts
   the same named decision from a different implementation.
3. The [form](studio/quest-form.json) describes the map and place pickers,
   ordering and preview. The [overview](studio/quests-page.json) lists
   current published quests. Retired quests leave that list. Compare a
   published revision with its draft and check which servers have accepted
   the release. Participation counts concern one page of up to 128 players
   on the selected quest. The read returns a cursor for the next page.
4. The service proposes a conditional progress change and names a reward
   slot on the supplied enrolment. The host pins the quest and reward,
   checks the evidence and issues a single receipt for that slot. Stop new
   enrolments before retirement and let players finish their pinned version.
5. To help one player, staff open [their page](studio/players-page.json),
   choose the player and the quest and let the quest start over. The
   [operation](types/reset.json) behind it names both in `about` and needs
   the right `trail.progress.write`. The player reads a message. A finished
   quest stays as it is, because the host pays its reward only once.
6. Players open the [quest list](lists/quests.json) with `/quests`, or from
   a menu that shows it. Each row comes from the `overview` function for that
   player. A click on a quest accepts it or gives it up. The words of these
   clicks are declared at the top of `part.toml`, so a character or a sign
   can offer them too.
7. A wardrobe can request the [finished fact](types/finished.json) for one
   player and quest with `trail.completed.read`. The host answers yes or no.
   The public completion event contains no player or progress data.

## Build the service

The only Atoll dependency is the public Rust SDK. Until it is published,
point Cargo at a local SDK source directory. For example, use the SDK from
a generated game project as a sibling named `atoll-game-sdk`. From this
folder, run

```sh
cargo test --locked --manifest-path rust/Cargo.toml --config 'patch.crates-io.atoll-game-sdk.path="../atoll-game-sdk"'
cargo build --locked --manifest-path rust/Cargo.toml --target wasm32-wasip2 --config 'patch.crates-io.atoll-game-sdk.path="../atoll-game-sdk"'
```

Keep Cargo output outside the folder you share. Put the resulting
`quests.wasm` in `components/`. After an intentional change, move the
old lock aside, run `atoll part check beacon-quests --lock` from the parent
directory and compare the file digests before saving a new `part.lock`.
The tests exercise proposals and model the host's read and receipt rules
in memory. Concurrent settlement and recovery require the host.

The example source and original assets are available under the MIT license.
