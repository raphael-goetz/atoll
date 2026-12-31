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

2. In a separate staff terminal, sign in. The command asks for the password
   without showing it and keeps the session in `~/.atoll/sessions.json`, readable
   only by you. A secret manager can set `ATOLL_SESSION` instead, which overrides
   the saved session. Keep the staff session out of the agent process.

   ```sh
   atoll auth login --server http://localhost:8080 --handle owner
   ```

   Set `EXPIRY_UTC` to a short, future RFC 3339 timestamp.
   The following command requests inspection of one namespace. It prints
   the proposed scope, grants and expiry to the terminal before confirmation.

   ```sh
   atoll agent token create --label build-inspector \
     --scope '{"namespace":"build"}' --expires-at "$EXPIRY_UTC" \
     --capability system.read --capability plans.read --capability jobs.read
   ```

   Review the exact effects and type `apply` to issue the token once. A
   script [reviews in two steps](#review-from-a-script) instead.
   Put only the returned credential in `ATOLL_BUILD_AGENT` in the client
   environment. Keep it out of command arguments, configuration, logs and
   source control. Use `token.list` to find its reference, then confirm
   `token.rotate` with that `token_id` in the issuing staff session. Update
   the client immediately. The old bearer stops working on apply. See
   [credential lifecycle](../../crates/atoll-auth/README.md#credential-lifecycle).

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
results and the staff approval control stay out of MCP. The network chooser
(`network.directory`) and staff pickers (`support.responders` and
`moderation.staff.candidates`) are also unavailable to MCP and Tern.
Annotations describe risk and retry behavior. Enforcement happens in Rust at
the registry and transaction boundaries.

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
| `atoll://v1/content/packs` and `atoll://v1/content/releases/{environment}` | Pack builds and content release history |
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
`next_cursor`. For resources append `?cursor=` and the handle to the original
URI. Use `&cursor=` if the URI already has a query. Concatenate `json_chunk`
values in byte-offset order before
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

   `atoll ops call plan.list` shows the plans you may confirm, newest first,
   with the operation, the scope and who asked. Without `--scope` it covers
   every scope your role reaches. It lists at most 100 plans and sets `more`
   if older ones wait too. A plan whose reviewer signed out waits again, marked
   `stale`. The first input contains `plan_id`. The second contains that same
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

### Review from a script

`--review` always needs a person at a terminal. A script signs in as staff,
prints the plan, checks it and then confirms exactly that plan by its digest:

```sh
atoll ops call role.create --input @role.json --plan --json > plan.json
atoll ops call role.create --input @role.json \
  --apply "$PLAN_ID" --approve-plan "$DIGEST" --json
```

`$PLAN_ID` and `$DIGEST` are `output.plan_id` and `output.digest` of the first
result. The host refuses a digest that does not belong to the plan, a changed
input and an expired plan. `atoll agent token create` takes the same `--plan`,
`--apply` and `--approve-plan` options. An API or agent token cannot confirm.

A confirmation counts only while the session that gave it is alive and its
account holds the needed roles. Keep the reviewer's session until the change
is done:

- For a plan that another credential applies, until that apply. If the session
  ends earlier, the plan waits for a new confirmation.
- For an operation that returns a job, until `job.get` reports the job as
  finished. The worker checks the confirmation again before it publishes. If
  the session has ended by then, the job fails and the change needs a new plan.

`atoll auth logout` ends the session, and so does a second `atoll auth login`
to the same host from the same home directory: it replaces the saved session,
withdraws its confirmations and stops commands that still use it. Scripts that
run in parallel therefore each use their own `HOME` or their own
`ATOLL_SESSION`.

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

## Tern, the Studio assistant

Tern is optional and off until an operator configures a provider for a
network. It has no authority of its own. Each turn runs as the signed-in
Studio user, so it can never do more than that user.

### Who may use and configure Tern

Three capabilities gate the assistant, and the built-in roles carry them:

| Capability | Built-in roles | Covers |
| --- | --- | --- |
| `assistant.use` | `builder`, `developer`, `admin`, `owner` | `assistant.status`, `assistant.turn`, `assistant.progress`, `assistant.cancel`, `assistant.stage` |
| `assistant.manage` | `admin`, `owner` | `assistant.configure`: provider, key and budgets; `assistant.test` |
| `assistant.private` | `owner` of the whole installation | `assistant.configure` with a loopback or private address |

`viewer`, `supporter`, `moderator` and the duty templates have neither.
Holding `assistant.use` adds no authority over content: each turn still runs
with the rights of the signed-in user, and Tern stays off until someone with
`assistant.manage` has configured a provider. The grant only lets these
roles spend the network's model budget. A signed-in user without
`assistant.use` sees a note in the Tern drawer that their role does not
include the assistant. While no provider is configured, the drawer links
admins and owners to the provider form and tells everyone else to ask an
admin. A test walks the operation registry and fails when
an operation needs a capability that no built-in role grants.

### Configure a provider

`assistant.configure` takes a provider, an optional key and the limits of
the network in scope. It needs `assistant.manage` and the usual plan and
apply. The key is write-only. It is sealed with ChaCha20-Poly1305 under the
node-local `assistant.key` file next to the embedded database, the same
mechanism as webhook signing secrets, and bound to the network. Plans,
results, `assistant.status`, errors and audit rows only show whether a key
is stored. The operation is excluded from MCP.

| Kind | Endpoint | Key | Cost |
| --- | --- | --- | --- |
| `remote` | Any OpenAI-compatible HTTPS base URL, such as `https://api.example.com/v1` | Required | Priced with `pricing`, disabled while `cost_budget_micros` is 0 |
| `local` | An OpenAI-compatible server on loopback or a private address, such as `http://127.0.0.1:11434/v1` | None | Free, still bounded by tokens |

```json
{"provider":{"kind":"local","endpoint":"http://127.0.0.1:11434/v1","model":"my-model"},
 "limits":{"max_completion_tokens":2048,"max_prompt_bytes":32768,"token_budget":200000,
           "cost_budget_micros":0,"max_rounds":12,"max_repairs":2}}
```

A loopback or private address, and so every `local` provider, needs the
additional `assistant.private` grant. Only an owner whose role covers the
whole installation holds it, in an interactive staff session; it cannot be
delegated or put in a custom role. Link-local and cloud metadata addresses
are always refused. The name of a `remote` provider must resolve to public
addresses only. Each request resolves the name once, checks every answer
with the [same rules as webhooks](../../crates/atoll-ops/src/hooks/transport.rs)
and connects only to the checked addresses, in order until one accepts the
connection, without a proxy. For a private target link-local answers are left
out; any other refused answer refuses the whole set. A private provider saved
before this grant existed is not contacted until an owner saves it again; a
turn, `assistant.test` and the status of moderation assist say so. For a
private address or a name that leads to one, `assistant.test` and a turn only
say whether a usable provider answered.

Tern appends `/chat/completions` to the endpoint and never follows
redirects. A turn may run for up to 180 seconds, longer than the default
30-second request deadline, and each provider request for at most 120
seconds, so a slow local model can answer. Before sending a request, Tern
reserves the estimated prompt tokens and the full completion allowance
at the configured prices. One store write checks and reserves both tokens
and cost so concurrent requests cannot reserve the same budget twice.
The provider may count more prompt tokens than Tern estimated, so actual
usage and charges can exceed the network budgets.
The reported usage then replaces the reservation. Without a usage report,
or when a request fails after it may have been accepted, the reservation
stays charged, is counted under `uncertain_micros` and is never retried
automatically. Reservations that a stopped control process left behind are
charged the same way when it starts again, before it serves any request.

A turn sends this to the provider, and nothing else:

- Tern's fixed instructions and the user's prompt.
- In Draft mode the JSON Schema of the content kind. For a mob it leaves out
  `model`, because the person chooses that.
- In a repair round, the model's earlier answers of the same turn and the
  reason each was rejected.
- In an item draft, the names, BLAKE3 hashes and kinds of up to 40
  files of the network's asset library, never their contents. A remote
  provider gets this listing only after someone with `assistant.manage` sets
  `share_library` in `assistant.configure` (**Send names of library files**
  in Studio). It is off by default; drafts then leave asset references out. A
  local provider always gets it.
- In a menu draft, the IDs and keys of up to 40 released items, only to a
  local provider. A remote provider learns no more than the item IDs the
  author writes in the prompt, whatever `share_library` says. A prompt
  without one is refused before anything is sent.
- In a mob draft, the key of the chosen model entry, to a remote provider only
  with `share_library`. Its ID, file, hash, bones and clips are never sent.
  Also the IDs of the items the person chose as drops, and to a local provider
  their keys.

Verify mode sends nothing to the provider.

A remote provider also receives the API key in the `Authorization` header.
Moderation assist uses the same provider and has its own
[approval for evidence](moderation-integrations.md#what-leaves-the-server). It
runs as a job, so it never holds up a turn. The preview of
`assistant.configure` names what will be sent and to which host.

### The provider form in Studio

**Tern settings** (`/settings/tern`, listed under Network for sessions that
may call `assistant.configure`, and linked from the drawer while Tern is off)
sets the provider kind (local endpoint or OpenAI-compatible endpoint), base
address, model name, API key, token budget and, for a remote provider, the
cost budget and the prices per million prompt and answer tokens. While both
prices are zero no cost is counted, so only the token budget limits use. The key field is a password field that appears only while no
key is saved, after **Replace key**, or when the scheme, host or port of the
base address differs from the saved one: a kept key never moves to another
address, and `assistant.configure` refuses that at `/api_key`. The page never receives the key: it
only shows "A key is saved", and the typed key is cleared from page state
before Save sends it. Save and Turn off first show the effects of the change,
such as what is sent to a remote provider and that moderation assist shares
it, and wait for **Apply**. **Remove key** drops it on the next save, which only
succeeds for a local endpoint. **Test connection** calls `assistant.test`,
which sends one small request to the saved provider and answers in plain
words: working, nothing at this address, wrong key, unknown model or wrong
path, another error status, not an OpenAI-compatible answer, no answer in
time, or a spent budget. For a loopback or private address it only tells a
usable provider from an unusable one. It spends a few tokens. **Turn off** applies
`assistant.configure` with `provider: null`.

### Modes and operations

| Operation | Grant | Effect |
| --- | --- | --- |
| `assistant.status` | `assistant.use` | Provider, limits and usage, never the key |
| `assistant.turn` | `assistant.use` | One bounded turn in `ask`, `draft`, `operate` or `verify` mode |
| `assistant.progress` | `assistant.use` | The step a running turn of the caller is in |
| `assistant.cancel` | `assistant.use` | End a running turn of the caller without a result |
| `assistant.stage` | `assistant.use` | Revalidate a draft proposal and plan `kraken.draft.add` |
| `assistant.test` | `assistant.manage` | One small request to the saved provider, explained in plain words |

- **Ask** returns a text answer and calls no operation.
- **Draft** needs the grant for `kraken.draft.create`, `content.read`, an
  existing environment, the content schema of this build and, for a menu, a
  released item to show as an icon, or for a mob a released `atoll.rig`
  entry. All are checked before the model is
  called, so a turn that could not end in a draft costs nothing. Studio offers Draft only to roles
  that may create drafts, so not to `builder`. It turns a brief into an item, mob or menu proposal. The answer is
  decoded against the content type (`atoll.item`, `atoll.mob`, `atoll.menu`)
  and rejected with a field path and reason if it does not fit. Tern sends
  the rejection back for at most `max_repairs` repairs and stops early on a
  repeated identical rejection. The accepted proposal, with its assumptions
  and open questions, is planned as `kraken.draft.create`. After the user
  applies it, `assistant.stage` plans `kraken.draft.add` in that draft. The
  draft then follows the normal Kraken review. Tern never requests review
  or release. Studio offers the Item, Menu and Mob kinds. An item proposal may leave
  out `model` and keeps the look of its base material, or use the exact path
  and hash of a model in the network's asset library. The prompt lists up to
  40 library files; any other reference is rejected, in the turn and again
  when the proposal is staged. Menu is always offered. If its schema or a
  released item is missing, Tern says what to do and no model is called. A
  menu answer is checked against the actions in the schema this network has
  stored, and every item, menu or other entry it names must exist, so a
  mistake is repaired in the turn. Studio links a staged menu to the entry
  editor.
- **A mob draft** needs a rigged model that a person brings. Tern cannot make
  a model file. Upload the `.bbmodel`, add an `atoll.rig` entry for it and
  have it released ([guide](../guide/publish-creature.md)).
  `model` in `assistant.turn` names that entry. With one entry in the network
  it can be left out; with several, Tern asks the person to choose and does
  not guess. `items` lists up to 16 released items the mob may drop. Tern
  fills in health, speed, damage, body, hitboxes, goals, drops of those items
  and spawn rules, within the [limits of a mob](mobs.md). It uses the name of
  a bone or an animation clip only if the prompt contains exactly that name,
  because only the pack build notices a wrong one. An answer
  outside these limits is refused with its field. Studio links the staged mob to the entry
  editor. Once published, the mob is on the Models page
  ([models and mobs](../development/content-editors.md#models-and-mobs)) like
  one made by hand.
- **What the checks of a draft cannot see.** The turn and `assistant.stage`
  apply the rules of `kraken.draft.add`. When a proposal is staged, each entry
  it names must be released or staged in the same draft, so a mob can be
  staged next to its model. Rules that need the content of the named entry
  are checked later. A review request finds a menu background that names no
  bitmap glyph of its font. Only Verify mode or `pack.check` names a bone or
  clip that the model lacks, or drops above the stack limit for items with
  small stacks. Review and publication do not look for them, so check a mob
  before you request review. An entry that was released after the draft was
  opened, or only in another environment, can be named too: a review request
  adds its current version to the release.
- **Operate** plans one mutation the model proposes. Applying it ends the
  exchange; Studio continues to staging only after a Draft turn. The operation must be
  visible to the user and allowed on agent surfaces, so credential
  exchanges, `plan.approve` and Tern's own operations are refused. A
  denied operation ends the turn without a repair.
- **Verify** takes a `draft_id` and runs two reads: `pack.check` builds the
  resource pack as a test, and `kraken.draft.validate` runs the checks of
  `kraken.review.request` without the request. It returns each problem under
  `findings`, as a sentence with its entry and field. Warnings of a build that
  succeeded, such as scaled geometry, are `notes`. They may be about an entry
  that was released earlier. Bedrock-only warnings appear separately under
  **Bedrock compatibility** in the pack report. The pack check looks at
  the release the draft was opened on. If the draft names an entry that is
  not in it, but is released by now, Verify says that bones and clips were not
  checked. The findings come from the checks. No model is asked and nothing is spent, but
  a provider must be configured, as for every mode. Verify can call only these
  two reads, so it never stages, plans or changes anything.
  `kraken.draft.validate` stops at its first problem, so check again after a
  fix. No finding does not replace the review.

A caller that gives a turn its own `turn_id` can follow and cancel it. Studio
does: it shows whether Tern asks the provider, checks the answer or prepares
the plan, with the mode, kind and environment the request was sent with, for
a check also the name of the draft, and
a **Cancel** button. A cancelled turn returns no proposal and no plan, so
nothing can be staged from it. If the provider had the request already, its
reservation stays charged and counts under `uncertain_micros`, the same rule
as for moderation assist. This also applies when the connection of the caller
breaks; such a turn has no audit row of its own. Nested calls that ended before have one.
Cancelling while Studio stages an entry drops that plan; the draft
that was opened before stays empty.

Some traces of a cancelled turn stay for a while. A turn that was cancelled
while it prepared a plan deletes that plan. If the connection breaks at that
moment, or the answer was already on its way to the browser, the plan stays
until it expires, at most five minutes. A protected plan is then still in the
reviewers' list, but nobody can apply it without its token. The test build of
a cancelled check runs to its end, and until then the next check answers
"Another pack is compiling. Retry when it finishes."

Tern issues every plan through the registry on the `assistant` agent
surface, exactly like MCP. Each plan returns a single-use `approval_token`
bound to the plan, its input and the user. Dry-runs and plans are audited
with redacted arguments and `surface: "assistant"`. Studio shows the plan's
changes with field titles from the operation's input schema, hides absent
values, keeps the exact input behind **Show raw input**, and applies it only
when the user presses **Apply**, sending the token in
the `x-atoll-approval-token` header. Protected changes still need a staff
reviewer's `plan.approve`. The turn operations are not listed on MCP.

### Try it with a real endpoint

1. Start the host and sign in to Studio as a staff member of a network with
   `assistant.manage`, `assistant.use`, `content.read` and `cms.write`.
2. Install the content schemas. `kraken.schema.install_packs` installs
   `atoll.item` and `atoll.mob` with the other
   [pack schemas](../guide/publish-content.md#make-the-item).
   `kraken.schema.install_interactions` installs `atoll.menu`, `atoll.npc`
   and `atoll.hologram` with the default action catalog. **Install built-in
   types** under **Content** in Studio installs both sets and all other types.
3. Open **Settings**, then **Tern**, choose the provider, enter the base
   address and model (and for a remote provider the key and a cost budget
   above zero), save, review the effects and apply, then press **Test connection**.
4. Open **Tern** in the header, choose Draft, the kind and the environment,
   and describe the content. A mob needs a released model entry: choose it
   under **Model** and tick the items it may drop. A menu needs a released item for
   its icons, so draft and release an item first. With a remote provider,
   also write the ID of each item in the prompt: it starts with `cnt_` and is
   in the address of the item's editor page. Review the plan, apply it, then apply the
   staging plan. Inspect the result under Kraken drafts.

### Not built yet

These requirements from [AI requirements](../requirements/ai.md) are not
part of step 96 and are not implemented. Do not read the assistant as
covering them.

| ID | Missing |
| --- | --- |
| AI-030 | Search and pinning of approved assets before generating |
| AI-031 | Seeded Blockbench model generation |
| AI-034 | Semantic diff, target preview and checks in the assistant panel |
| AI-035 | Disposable test worlds for generated content |
| AI-036 | Editing a proposal and rerunning checks in the panel |
| AI-042 | Opt-in Rust inference worker |
| AI-043 | Verification report levels |
| AI-044 | Release gates for assistant output |
| AI-045 | Provider evaluation suites |
| AI-046 | Saved recipes and scheduled evaluations |
