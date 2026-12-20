# ADR-0011 · MCP agents, optional copilot and human authorization

**Status** Accepted · **Date** 2026-12-20

## Context

A creator should be able to draft and test a change with an existing agent, without configuring model access in Atoll. A tool call can also affect live players. The system needs to distinguish who proposed a change, who authorized it and what actually happened.

## Decision

Treat Claude Code, Codex and other external agents as first-class **Model Context Protocol (MCP)** clients. Expose typed tools, resources and prompts through `atoll-mcp` using the same operation registry as Studio and the CLI ([ADR-0005](0005-operation-registry.md)). Use authenticated local standard input and output by default. No Atoll model provider is required.

The built-in Studio copilot (`atoll-ai`) is optional. Support a local model or a provider with an operator-supplied key. Keep provider credentials on the server. Limit agent authority to the intersection of delegation, user capabilities and project policy. Treat imported text and tool output as data. Write proposed content into attributed drafts.

**Production deployments, destructive operations, permission changes and sanctions always require explicit, attributable human authorization.** Present the exact target and effects in a trusted Studio or interactive CLI session. Bind confirmation to the authenticated reviewer, plan digest and expiry. Recheck it at apply and record the actor and delegation in the audit. An agent cannot approve itself. The same confirmation rule covers outbound support replies under AI-013.

## Consequences

Operators can work without paid inference. Review can pause a workflow, and changed inputs invalidate approval. A moderation summary can suggest an action but cannot impose a sanction.

## Alternatives considered

- **Hosted copilot as the only interface** centralizes model access but makes provider availability a prerequisite.
- **An agent with administrator powers** reduces review steps but lets an untrusted instruction trigger changes outside the user's delegated scope.

## Verification

With no provider configured, use each reference MCP client to inspect, draft, verify and deploy to development within scope. Attempt each protected action with agent-only confirmation, expired approval and a changed target. Verify denial and a redacted audit trail, then verify an explicitly authorized plan succeeds once.

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 12–13, 70, 87, 89 and 94–96.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
- [raphael-goetz/atoll/docs/requirements/ai.md](../requirements/ai.md), AI-007–015, AI-020–027 and AI-039.
- [raphael-goetz/atoll/docs/requirements/moderation.md](../requirements/moderation.md), MD-044.
