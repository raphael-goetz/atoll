# ADR-0013 · Capabilities, audit, privacy and stored secrets

**Status** Accepted · **Date** 2026-12-20

## Context

A revoked moderator might still have a live subscription or a saved replay cursor. A sanction written without its audit event would leave a decision that staff could not reconstruct. Support conversations and evidence also need distinct access and retention policies. See [raphael-goetz/atoll/docs/requirements/moderation.md](../requirements/moderation.md), MD-004–009, MD-034 and MD-046–050.

## Decision

Apply one **capability-based authorization** policy to every surface, including local calls, REST, Studio, CLI, MCP, node and runtime requests, in-game actions and subscriptions.

1. `atoll-auth` authenticates the principal and checks the requested action, resource and scope. Deny missing grants. Filter discovery, data and events. Check subscription creation, delivery and replay, and terminate affected streams on revocation. Apply the explicit authorization gates in [ADR-0011](0011-ai-clients.md) regardless of client.
2. Commit each mutation with its redacted audit record and required outbox entries in the same transaction ([ADR-0004](0004-storage.md)). Record actor, delegation, action, scope, target, time and outcome. Audit denials and privileged reads separately. Keep evidence under its own retention policy.
3. `atoll-moderation` owns the GDPR export and erasure registry. Every subsystem holding personal data registers discovery, export, erasure, retention and third-party redaction handlers. Verify the requester, track progress, purge eligible derived data and record exceptions and backup expiry.
4. Encrypt secrets at rest. Hold key material separately from protected data, scope and rotate credentials, and use references in templates. Exclude secret values from packs, browser bundles, logs, traces and model context. Authenticate and encrypt cross-machine traffic.

## Consequences

An audit write failure aborts the mutation. New stores need privacy handlers, and restore procedures must account for prior erasures. Losing key material can make backups unusable. Operators still need to define retention periods and review exceptions.

## Alternatives considered

- **Role checks only in the UI** simplify screens but leave direct calls and replay unchecked.
- **Asynchronous audit from diagnostic logs** reduces work in the transaction but can lose records after commit or copy sensitive payloads into telemetry.

## Verification

Revoke a live reader and replay its cursor. Inject an audit write failure and check that no sanction or notification commits. Exercise export and erasure across every registered store, including indexes and recovery from backup. Inspect stored records and telemetry for plaintext secret values.

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 12–13, 67, 81–90 and 95–97.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
- [raphael-goetz/atoll/docs/requirements/platform.md](../requirements/platform.md), PL-019–026.
- [raphael-goetz/atoll/docs/requirements/cms.md](../requirements/cms.md), KR-008 and KR-021–023.
- [raphael-goetz/atoll/docs/requirements/cloud.md](../requirements/cloud.md), CL-009 and CL-038–041.
- [raphael-goetz/atoll/docs/requirements/ai.md](../requirements/ai.md), AI-007, AI-012–014 and AI-039.
