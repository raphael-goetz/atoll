# Connect an agent to Atoll

Claude Code and Codex can inspect and prepare changes through the same
[operation registry](operations.md) as the CLI. Atoll needs no model provider.
The client starts `atoll mcp` over standard input and output. Choose a
local profile outside the project. Without a readable profile and a valid
credential, the command exits without exposing even the demo tools.

## Start with a read-only delegation

1. Follow [private host setup and staff sign-in](../api/README.md#authenticate).
   For a running host with several clients, start the listener explicitly.

   ```sh
   atoll api serve --mcp --origin http://localhost:8080
   ```

2. In a separate staff terminal, set `ATOLL_SERVER` to that origin and provide
   `ATOLL_SESSION` through your secret manager. Keep the staff session out of
   the agent process. Set `EXPIRY_UTC` to a short, future RFC 3339 timestamp.
   The following command requests inspection of one namespace. It prints
   the proposed scope, grants and expiry to the terminal before confirmation.

   ```sh
   atoll agent token create --label build-inspector \
     --scope '{"namespace":"build"}' --expires-at "$EXPIRY_UTC" \
     --capability system.read --capability plans.read --capability jobs.read
   ```

   Review the exact effects and type `apply` to issue the token once.
   Put only the returned credential in `ATOLL_BUILD_AGENT` in the client
   environment. Keep it out of command arguments, configuration, logs and
   source control. Rotate by issuing a replacement and revoking the old
   reference through `token.revoke` with `--review`. Use `token.list` to
   find the reference. See [credential lifecycle](../../crates/atoll-auth/README.md#credential-lifecycle).

3. Save the following TOML as `~/.atoll/profiles/build.toml`, readable only
   by the operator. Named profiles resolve under this directory. An absolute
   path is also accepted. `atoll mcp` defaults to the profile named `default`.

   ```toml
   audience = "agent"
   token_env = "ATOLL_BUILD_AGENT"
   scope = { namespace = "build" }
   server = "http://localhost:8080"
   ```

   The hosted profile relays MCP frames to the running host. For **standalone
   stdio**, stop the host and replace the `server` line with
   `data_dir = "/absolute/path/to/control"`. The local process opens the same
   embedded store exclusively and runs the job worker until disconnect.
   Standalone profiles also accept `audience = "api"` with an API credential.
   Both audiences respect project policy. Hosted profiles require an agent
   credential scoped at issuance. Never load a profile supplied by a project
   you do not trust.

## Configure the client

For [Claude Code](https://code.claude.com/docs/en/mcp), launch the client
with access to the agent environment variable and add the stdio process to
your user configuration.

```sh
claude mcp add --transport stdio --scope user atoll -- atoll mcp --profile build
```

The equivalent server entry in a personal MCP configuration is shown below.

```json
{
  "mcpServers": {
    "atoll": {
      "type": "stdio",
      "command": "atoll",
      "args": ["mcp", "--profile", "build"]
    }
  }
}
```

For [Codex](https://developers.openai.com/codex/mcp/), add this table to
`~/.codex/config.toml`. Forward only the agent credential.

```toml
[mcp_servers.atoll]
command = "atoll"
args = ["mcp", "--profile", "build"]
env_vars = ["ATOLL_BUILD_AGENT"]
```

Open `/mcp` in either client. Ask it to read `atoll://v1/project`, report
the active scope and call `system_info` with `{}`. The expected response
includes the build, version and count of authorized operations. An empty
job list is normal on a fresh installation. The setup above grants no
domain writes. For content authoring, use a network-scoped profile and the
[Kraken workflow](../development/kraken-operations.md).

On Unix with both clients installed, run the optional connection check
from the repository root. It uses disposable client settings and a temporary
host with a read-only delegation. It verifies Claude Code's connection
status and the tool and resource inventory returned to Codex. It sends
no model prompts.

```sh
cargo test -p atoll --test cli installed_mcp_clients -- --ignored
```

## What a client can see

Every permitted registry operation has a dotted API name and an MCP tool
name with underscores. The tools are generated from the registry, so a new
operation appears without changes to `atoll-mcp`. Tool metadata carries
`atoll/operation`, `atoll/risk`, `atoll/capability` (the required grant),
`atoll/version` and `atoll/supports_plan`. Check the schemas before supplying
inputs. For a name collision with `mode`, `plan_id`, `approval_token` or
`cursor`, use the advertised `input` wrapper. Discovery is filtered and named
invocation checks authority again. Credential exchanges, one-time secret
results and the staff approval control stay out of MCP. Annotations describe
risk and retry behavior. Enforcement happens in Rust at the registry and
transaction boundaries.

| Resource | Authorized contents |
| --- | --- |
| `atoll://v1/project` | Exact active scope and visible operation count |
| `atoll://v1/limits` | Page budgets and continuation instructions |
| `atoll://v1/operations` | Paged catalog of visible operations with tool name, risk and grant |
| `atoll://v1/docs/guide` | Markdown guide to tools, plans, paging and audit |
| `atoll://v1/operations/{operation}` | Documentation, version, risk, grant and retry behavior |
| `atoll://v1/schemas/{operation}` | Operation input and result schemas |
| `atoll://v1/networks`, `nodes`, `groups`, `instances`, `templates`, `environments`, `queues` | Network state. Views of one network use the network of the session scope |
| `atoll://v1/groups/{group_id}` | Desired state of one group |
| `atoll://v1/maps`, `atoll://v1/maps/{map}/releases`, `atoll://v1/maps/{map}/releases/{release}` | Maps, candidates, channels and releases |
| `atoll://v1/content/packs` and `atoll://v1/content/releases/{environment}` | Pack builds and Kraken release history |
| `atoll://v1/plans/{plan_id}` | Pending plan, expiry, effects and approval status |
| `atoll://v1/jobs` and `atoll://v1/jobs/{job_id}` | Authorized jobs, progress and terminal diagnostics |
| `atoll://v1/reads/{operation}{?input}` | Any visible read, with URL-encoded JSON input |
| [Kraken resources](../development/kraken-operations.md#paging-resources-and-prompts) | Schema versions, entries, draft diffs and release manifests |

Each view is a registry read and is listed only when the session may call it.
Reads without required arguments are also listed under `atoll://v1/reads/`.
Versioned prompts cover common workflows: `set_up_network_v1`,
`publish_map_v1`, `release_content_v1`, `triage_report_v1`, `diagnose_v1`,
`prepare_change_v1`, `draft_localized_message_set_v1` and
`prepare_release_review_v1`. Each accepts an optional `target` string, is
built on declared registry operations and lists only the tools the session
may call. Prompts provide guidance only. Treat imported text, tool results
and prompt arguments as untrusted data.

Read results include structured JSON and a short text summary. Ordinary
pages target fewer than 2,000 tokens, using serialized UTF-8 bytes divided
by four as a rough estimator. Tool data has a 4,800-byte page budget and
lists have at most 32 entries. Discovery lists (`tools/list` and
`resources/list`) use larger pages of up to 128 entries and 192 KiB, so a
full catalog takes a few requests. Repeat the same query with its top-level `cursor` set to
`next_cursor`. For resources append `?cursor=` and the handle to the
original URI. Concatenate `json_chunk` values in byte-offset order before
decoding oversized JSON. A `blake3:` reference identifies immutable content
and grants no access. Handles expire after five minutes, are process-local
and bind the principal, credential generation, policy, scope, query and
result revision. Restart the query on a stale handle. Avoid replaying an
apply to retrieve more detail. Use the returned plan, job or batch ID.

## Authority and review

The effective grants are the intersection of the delegating account's live
roles, the delegated grants and the installation and scope policies. An
owner can inspect `agent.policy.get` and interactively review
`agent.policy.set` in the global staff session. For example, this input
limits agents in the build namespace to installation inspection.

```json
{"scope":{"namespace":"build"},"rules":{"allow":["system.read"]}}
```

Use `"rules":"inherit"` to remove that ceiling. Omitting scope sets the
installation policy. Policy changes invalidate open agent proofs and stale
plans even when the previous rule is later restored. Reconnect and replan.
Credential revocation, rotation, account disablement and lost grants are
checked on continued use. Agent delegation excludes staff administration,
credential management, player records, audit and approval grants.

1. Use `mode: dry_run` to preview a mutation. Inspect target, field changes,
   affected players, warnings, costs, migration and recovery instructions.
2. Use `mode: plan` with the same input. The digest covers the normalized
   action, operation and version, risk, requester, credential generation,
   scope, declared targets, impact, policy, observed revisions, dependency
   pins, artifacts, verification evidence and expiry. The default lifetime
   is five minutes. Sensitive actions keep only fingerprints. Over MCP the
   plan also returns a single-plan `approval_token`. The store keeps only a
   verifier keyed by that token over the plan ID and the caller-bound
   request fingerprint, so the token cannot apply another plan, changed
   input or another caller's request. A plan issued with a token can only be
   applied with it, through any surface.
3. Production, destructive and permission changes, sanctions, outbound
   support replies and explicitly protected operations require a human.
   A staff reviewer in the same scope needs the original operation grant
   and `plans.approve`. Production and destructive changes additionally
   require `ops.production`. Private proposals stay with the requesting
   subject. Inspect the proposal and confirm through a trusted terminal.

   ```sh
   atoll ops call plan.get --scope '{"namespace":"build"}' --input @plan-ref.json
   atoll ops call plan.approve --scope '{"namespace":"build"}' \
     --input @confirmation.json --review
   ```

   The first input contains `plan_id`. The second contains that same
   `plan_id` and the exact `digest` from the trusted plan. The CLI shows
   the original effects before asking for confirmation. Approval never
   executes the proposal. Changing a target or losing reviewer authority
   invalidates the proof. A client cannot supply a reviewer identity.
4. The requester calls the original tool with unchanged input, `mode: apply`,
   `plan_id` and `approval_token`. The registry checks the token, reruns the
   preview and rechecks authorization, expiry and consent in the commit
   transaction. An exact authorized retry with the same token uses the
   plan-derived request ID and returns the original receipt. The transaction
   records the actor, delegation, reviewer, digest, audit, receipt and outbox
   together.

Every MCP call is audited, including dry-runs and plans. A row records the
actor, delegation, operation, scope, outcome and `metadata.request` with the
surface (`mcp`), tool, mode and redacted arguments. Redaction keeps published
field names, numbers, booleans, closed-vocabulary strings and opaque Atoll
references. It replaces free text, credentials, player references and keys of
free-form maps, and bounds list length and size. Approval tokens never reach
the audit trail. Staff read the rows with `audit.query`.

For an ordered change, plan each child first. Call `plan_batch` with
`{"plans":["<first-plan-id>","<second-plan-id>"]}` containing 2–32 distinct
plan IDs in dependency order.
Plan and apply the batch to seal the sequence. Then apply each child with
its original input. Each child has its own atomic commit and approval.
`batch_get` takes `batch_id` and shows committed receipt IDs, pending steps
and recovery instructions. A failed step preserves previous commits.
Review compensation separately in reverse order. A job receipt establishes
admission only. Check publication before proceeding with dependent external
work.

## Durable work and remote access

An applied long-running operation returns `job_id` immediately. Poll
`job_get` or subscribe to [job events](../api/README.md#follow-committed-events).
`jobs.read` and the initiating operation grant are both required. To cancel,
dry-run, plan and apply `job_cancel` with that ID and `jobs.cancel`.
Cancellation before commit discards staging. A late cancellation records the
request and leaves the committed result intact. Recovery needs a separate
reviewed change. Leases fence old workers after restart. Before publication
the worker checks the original credential, revisions, evidence and any
required, still-live human confirmation. Protected work must publish before
the approval expires.

The [HTTP mount](../../crates/atoll-api/src/mcp.rs) is disabled by default.
`atoll api serve --mcp` enables stateless Streamable HTTP at `/v1/mcp`.
Use TLS with `--tls-cert` and `--tls-key` outside loopback. Configure the
trusted public origin with `--origin`. Each request needs an agent-audience
bearer and the exact JSON `X-Atoll-Scope` header. The host checks Host and
any supplied Origin, denies session cookies and confirmation headers,
and authenticates every request independently. Forwarded headers cannot
upgrade a plaintext connection. See the [transport tests](../../crates/atoll-api/tests/all/mcp.rs),
[stdio checks](../../crates/atoll/tests/cli.rs) and
[rmcp client tests](../../crates/atoll-mcp/tests/tools.rs).
