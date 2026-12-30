# Add an operation

You'll save a practice team size from a terminal and read it back with
an MCP tool. The example stores a number without changing a game.

**You need** [Rust and a copy of Atoll](first-change.md). Work from the
repository root. For live calls, [start a test network](first-change.md#build-studio-and-start-a-test-network)
and use the [terminal commands for a source build](terminal.md).

## 1. Follow one operation

Find `SystemInfo` in [system.rs](../../crates/atoll-ops/src/system.rs).
All four clients use this [registry entry](../architecture/operations.md).
It requires `system.read`, takes an empty object and returns `SystemInfoOutput`.

| Where | How to ask for the same information |
| --- | --- |
| Terminal | Inspect the input and output with `atoll ops describe system.info`. Run `atoll ops call system.info --json`. |
| HTTP | Send `POST /v1/operations/system.info` with `{"input":{}}` in an [authenticated request](../api/README.md#authenticate). |
| Model Context Protocol (MCP) | Call the AI tool `system_info` with `{}`. |
| Studio | In **Settings**, open **Developer console**, find `system.info` and choose **Run query**. |

**It worked if you see `version`, `build` and `uptime_seconds`.**
Without a host the terminal has only `system.read`.

## 2. Choose a read or a write

| Strongest effect | Example | What the caller needs |
| --- | --- | --- |
| `Risk::Read` | Read a team size | Permission to ask |
| `Risk::Write` | Save a team size | Permission, a plan and an explicit apply |
| `Risk::Production` | Change a live deployment | A plan confirmed by staff with the operation permission and `ops.production` |
| `Risk::Destructive` | Stop an instance | The same staff confirmation as production |

A **scope** limits where a permission applies, for example to one network.
Permission changes, sanctions and outbound support replies also need staff
confirmation. Set `Mutation::HUMAN_CONFIRMATION` to protect another write.
Only staff can [approve an agent's plan](../architecture/ai.md#authority-and-review)
with `plan.approve`. They need `plans.approve` and the operation permission in that scope.

**It worked if only `practice.set` changes the number for that scope.**
`practice.get` reads it.

## 3. Read the team size

Create `crates/atoll-ops/src/practice.rs`. Keep local types here. Put types
shared with Rust clients in the [atoll-types crate](../../crates/atoll-types/src/operations.rs).

```rust
use crate::{Context, Impact, Mutation, Operation, Preview, ReadOperation, Risk, WriteServices};
use atoll_store::{ReadTransaction, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

const SIZES: Table<str, u8> = Table::new("practice.sizes", 1);

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Empty {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Size {
    #[schemars(range(min = 1, max = 16))]
    players: u8,
}

pub(crate) struct Get;

impl Operation for Get {
    type Input = Empty;
    type Output = Size;
    const NAME: &'static str = "practice.get";
    const SUMMARY: &'static str = "Read the practice team size";
    const DESCRIPTION: &'static str = "Return two players until a size is saved.";
    const CAPABILITY: &'static str = "practice.manage";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<Size, ApiError> {
        let store = &ctx.service::<WriteServices>()?.store;
        let row = store.read(|tx| tx.get(SIZES, &ctx.principal.scope))?;
        Ok(Size { players: row.map_or(2, |r| r.value) })
    }
}
```

Key the row by the verified scope. For a game, check the target in its
Rust service too. A missing `JsonSchema` gives a trait bound error.

**It worked if the first read in step 6 returns `{"players":2}`.**

## 4. Preview and save the change

Append this to `practice.rs`. The schema tells clients the range. Check it again in `preview`.

```rust
pub(crate) struct Set;

impl Operation for Set {
    type Input = Size;
    type Output = Size;
    const NAME: &'static str = "practice.set";
    const SUMMARY: &'static str = "Save the practice team size";
    const DESCRIPTION: &'static str = "Save 1 to 16 players per team in this scope.";
    const CAPABILITY: &'static str = Get::CAPABILITY;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

impl Mutation for Set {
    fn preview(&self, ctx: &Context, input: &Size, tx: &impl ReadTransaction)
        -> Result<Preview, ApiError>
    {
        if !(1..=16).contains(&input.players) {
            return Err(ApiError::new(ErrorCode::InvalidInput,
                "Choose 1 to 16 players per team"));
        }
        let row = tx.get(SIZES, &ctx.principal.scope)?;
        let before = row.as_ref().map_or(2, |r| r.value);
        Ok(Preview {
            observed: json!({"revision": row.map(|r| r.version)}),
            impact: Impact {
                changes: json!({"before": before, "after": input.players}),
                resources: vec!["practice.sizes".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: Size, tx: &mut WriteTx) -> Result<Size, ApiError> {
        tx.put(SIZES, &ctx.principal.scope, &input.players, None)?;
        Ok(input)
    }
}
```

A dry run shows `impact`. A [plan](../architecture/operations.md#changes-that-require-a-plan)
binds it to the request and the revision in `observed`. On apply the registry
rechecks access, expiration and `preview` in the write transaction.
Even changing the size back to its old value makes the plan stale (`conflict`).

**It worked if a dry run shows both sizes without saving.** Apply saves
the change, audit record, retry receipt and `operation.applied` event together.
[Subscribers](../architecture/operations.md#publishing-changes) read the new size with `practice.get`.

## 5. Register both and grant access

In [lib.rs](../../crates/atoll-ops/src/lib.rs) add `mod practice;` after
`mod player_console;`. In `Registry::standard`, insert two lines before `jobs::register`.

```rust
        registry.register_read(practice::Get)?;
        registry.register_mutation(practice::Set)?;
        jobs::register(&mut registry)?;
```

In [roles.rs](../../crates/atoll-auth/src/roles.rs) add `"practice.manage",`
before `"dev.debug",` in the `developer` list. The `owner` role inherits it.

**It worked if both names appear in OpenAPI.** Omit a registration and
dispatch returns `Unknown operation`. A duplicate name or MCP spelling gives
`RegistrationError::Duplicate`. A mismatched risk gives `WrongRisk`.

## 6. Test the calls

Append this to [registry.rs](../../crates/atoll-ops/tests/all/registry.rs).
`Fixture` provides a temporary store and a caller without the grant.
A zero lifetime expires a plan immediately. Reuse `retry` for the same request ID.

```rust
#[tokio::test]
async fn practice_size() {
    let f = Fixture::new();
    let mut ctx = f.ctx.fresh();
    ctx.principal = Principal::new("coach", ["practice.manage"]);
    let set = "practice.set";
    let change = |mode| Call { input: json!({"players": 4}), mode, plan_id: None };
    let r = &f.registry;
    let read = || r.dispatch(&ctx, "practice.get", Call::default());
    let denied = r.dispatch(&f.ctx, set, change(Mode::Plan)).await.unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    let dry = r.dispatch(&ctx, set, change(Mode::DryRun)).await.unwrap();
    assert_eq!(dry["changes"], json!({"before": 2, "after": 4}));
    let mut short = WriteServices::new(f.store.clone(), Audit { fail: false });
    short.plan_ttl = Duration::ZERO;
    let expired = ctx.fresh().with_service(short);
    let save = |v| {
        let p: Plan = serde_json::from_value(v).unwrap();
        Call { plan_id: Some(p.plan_id), ..change(Mode::Apply) }
    };
    let old = r.dispatch(&expired, set, change(Mode::Plan)).await.unwrap();
    let error = r.dispatch(&ctx, set, save(old)).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(read().await.unwrap(), json!({"players": 2}));
    let new = r.dispatch(&ctx, set, change(Mode::Plan)).await.unwrap();
    let request = save(new);
    let retry = ctx.fresh();
    for _ in 0..2 {
        let result = r.dispatch(&retry, set, request.clone()).await.unwrap();
        assert_eq!(result, json!({"players": 4}));
    }
    assert_eq!(read().await.unwrap(), json!({"players": 4}));
    let mut events = f.store.subscribe_from(0);
    drop((expired, ctx, retry, f));
    let event = events.recv().await.unwrap().unwrap();
    assert_eq!(event.topic, "operation.applied");
    assert_eq!(event.payload["operation"], set);
    assert!(events.recv().await.unwrap().is_none());
}
```

Run the tests and [review the OpenAPI snapshot](test-a-change.md#review-a-changed-snapshot).

```sh
cargo test -p atoll-ops --test all registry::
cargo test -p atoll-auth --lib every_operation_capability_is_granted_to_a_builtin_role_or_excused
ATOLL_BLESS_OPENAPI=1 cargo test -p atoll-api --test openapi openapi_snapshot
cargo test -p atoll-api --test openapi
git diff -- docs/api/openapi.json
```

**It worked if `practice_size` sees two replies and one event.** The role test
names missing grants. Check both new paths and the 1 to 16 range in the
diff. Include the updated snapshot with the change.

## 7. Try the commands

Rebuild and restart Atoll. [Sign in](terminal.md#sign-in-and-run-an-operation)
as owner. Type `apply` after checking the plan.

```sh
scope='{"namespace":"build"}'
get_size=practice.get set_size=practice.set
atoll ops call "$set_size" --scope "$scope" --input '{"players":4}' --dry-run
atoll ops call "$set_size" --scope "$scope" --input '{"players":4}' --review
atoll ops call "$get_size" --scope "$scope"
```

[Connect a client](../architecture/ai.md) with `atoll mcp --profile build`.
Include `--capability practice.manage` when issuing its token. Ask it to call
`practice_get` with `{}`, then `practice_set` with `{"players":6,"mode":"plan"}`.
After review, call `practice_set` with `"mode":"apply"`, the same `players`
and the returned `plan_id` and `approval_token`. Repeat the terminal read.

In Studio, find both names in **Developer console**. Each network has its
own size. If a name is missing, check `practice.manage` in that scope.
Add a line to the [terminal guide](terminal.md), for example “With
`practice.manage`, read the size with `practice.get` or change it with
`practice.set` and `{"players":4}`.”

**It worked if MCP reads 4 and the terminal then reads 6.**

## Next

[Add a page to Studio](add-a-studio-page.md) for an existing operation.
