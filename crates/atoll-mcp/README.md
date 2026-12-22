# atoll-mcp

The Atoll Model Context Protocol server, built on `rmcp`. It is generated from
the `atoll-ops` registry: every operation that may enter model context becomes
a tool with its input schema, result schema (for reads), risk, required
capability and version. A new operation appears without changes here.

- **Tools.** One per registry operation, filtered by the session's live
  grants on discovery and checked again on every call. Credential exchanges,
  one-time secrets and the staff approval control never enter MCP.
- **Resources.** Read-only views over registry reads: networks, nodes, groups,
  instances, templates, environments, queues, maps and map releases, packs,
  content releases, jobs, plans, Kraken objects, the operation catalog,
  schemas and documentation. `atoll://v1/reads/{operation}{?input}` reaches
  any other visible read. Results are paged and bounded.
- **Prompts.** Versioned workflows built on real operations:
  `set_up_network_v1`, `publish_map_v1`, `release_content_v1`,
  `triage_report_v1`, `diagnose_v1`, `prepare_change_v1`,
  `draft_localized_message_set_v1` and `prepare_release_review_v1`. Rendering
  lists only the tools the session may call and grants no authority.
- **Plan and apply.** Mutations dry-run by default. `mode: "plan"` returns a
  plan with an `approval_token`. Apply requires `plan_id`, the unchanged input
  and that token. The registry checks the token against the stored plan, its
  normalized input and the caller inside the commit transaction. Destructive,
  production, permission and sanction plans additionally need a staff
  confirmation in a trusted session (ADR-0011). An agent cannot approve itself.
- **Audit.** Every call, including dry-runs and plans, writes an audit row with
  the caller, delegation, tool, mode, outcome and redacted arguments. Free text,
  credentials, player references and free-form map keys are replaced.
- **Transports.** Standard input and output (`atoll mcp`) and stateless
  Streamable HTTP (`atoll api serve --mcp`, mounted at `/v1/mcp`).

## Set up a client

Issue a scoped agent credential from a staff terminal and write a profile, as
described in `docs/architecture/ai.md`. A profile names the scope, the
environment variable that holds the credential and either a running host or a
local data directory. Replace the network ID with your own.

```toml
# ~/.atoll/profiles/build.toml
audience = "agent"
token_env = "ATOLL_BUILD_AGENT"
scope = { network = "net_01J00000000000000000000000" }
server = "http://localhost:8080"
```

### Claude Code

```sh
claude mcp add --transport stdio --scope user atoll -- atoll mcp --profile build
```

Launch Claude Code with `ATOLL_BUILD_AGENT` in its environment. Or add the
server to a personal MCP configuration.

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

### Codex

Add this table to `~/.codex/config.toml`. Forward only the agent credential.

```toml
[mcp_servers.atoll]
command = "atoll"
args = ["mcp", "--profile", "build"]
env_vars = ["ATOLL_BUILD_AGENT"]
```

### Remote clients over Streamable HTTP

Start the host with `atoll api serve --mcp --origin https://atoll.example`
and TLS. Each request carries `Authorization: Bearer <agent credential>` and
`X-Atoll-Scope` with the exact JSON scope of that credential. Prefer the stdio
relay above: it keeps the credential out of client configuration files.

## Embedding

`OperationServer::new` binds a registry to one authenticated `Context`.
`serve_stdio` runs a session over standard input and output, and
`io_transport` runs the same framing over any byte stream. The HTTP mount in
`atoll-api` builds a fresh server per authenticated request.

## Tests

`cargo test -p atoll-mcp` covers discovery, paging, resources and prompts with
an in-process rmcp client. `cargo test -p atoll-api --test all mcp_protocol::` runs
the same protocol checks over the stdio framing and over Streamable HTTP with
real scoped agent credentials, plan and apply, and audit rows.
