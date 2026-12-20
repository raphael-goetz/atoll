# Add an operation

Define the contract and handler together in `atoll-ops`. Here is a small read
that returns the version with an optional product name. In the crate itself,
import these traits from `crate`. For domain work, call a Rust service obtained
with `ctx.service::<T>()?`.

```rust
use atoll_ops::{Context, Operation, ReadOperation, Registry, RegistrationError, Risk};
use atoll_types::ApiError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Options {
    #[serde(default)]
    labeled: bool,
}

#[derive(Serialize, JsonSchema)]
struct Version { version: String }

struct ShowVersion;

impl Operation for ShowVersion {
    type Input = Options;
    type Output = Version;
    const NAME: &'static str = "system.version";
    const SUMMARY: &'static str = "Show the Atoll version";
    const DESCRIPTION: &'static str = "Include the product name when labeled is true.";
    const CAPABILITY: &'static str = "system.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ShowVersion {
    async fn execute(&self, _: &Context, input: Options) -> Result<Version, ApiError> {
        let prefix = if input.labeled { "Atoll " } else { "" };
        Ok(Version { version: format!("{prefix}{}", env!("CARGO_PKG_VERSION")) })
    }
}

fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(ShowVersion)
}
```

Call `register(&mut registry)?` in `Registry::standard` alongside `system.info`.
The control host uses `atoll_auth::registry()` to add the identity contracts
and their domain handlers. See
[raphael-goetz/atoll/crates/atoll-auth/README.md](../../crates/atoll-auth/README.md)
for bootstrap, credential exchange and scoped request construction.
Keep the dotted name stable and bump `VERSION` for incompatible changes. The
registry filters discovery and checks the capability again before execution.
Rebuild and compare the following calls with the same principal.

| Surface | Call after registration |
| --- | --- |
| CLI | `atoll system version --labeled` or `atoll ops call system.version --input '{"labeled":true}'` |
| REST | `POST /v1/operations/system.version` with `{"input":{"labeled":true}}` on the host's `atoll_api::router` |
| MCP | Start `atoll mcp` and call `system_version` with `{"labeled":true}` |

Use `atoll ops describe system.version` to check both schemas. For nested inputs,
`--input @file.json` reads a file and `--input -` reads stdin. MCP wraps inputs
that would collide with `mode` or `plan_id` under `input`.

## Changes that require a plan

Implement `Mutation` and use `register_mutation`. The control host supplies
`WriteServices::new(store, audit_sink)` through `Context::with_service`.
`Authenticator::context` installs the transactional audit sink and identity
services. The local demo grants only `system.read`.

1. In `preview`, read from the supplied snapshot. Put revisions and dependency
   pins in `Preview::observed` and public changes, warnings and recovery in
   `impact`. Dry-run returns this impact. Plan adds an ID, digest and UTC expiry.
2. Apply with the same input and the returned `plan_id`. The registry reruns
   the preview inside a write transaction. A changed digest or expired plan
   returns `conflict`. Protected plans require explicit staff confirmation
   through `Context::with_approval`. The reviewer must have the operation grant
   and, for production or destructive plans, `ops.production`.
3. In `apply`, stage all changes in the supplied transaction. Audit, outbox,
   plan consumption and the retry receipt commit together. Retry an uncertain
   commit with the same scoped request ID and payload. Credential issuance
   is single-use. Retrying it returns a conflict to avoid persisting secrets.

See `raphael-goetz/atoll/crates/atoll-ops/tests/registry.rs` for a working
mutation and `raphael-goetz/atoll/docs/adr/0005-operation-registry.md` for the
shared client contract.
