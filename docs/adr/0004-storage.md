# ADR-0004 · Embedded transactions and content-addressed blobs

**Status** Accepted · **Date** 2026-12-20

## Context

A promotion changes an environment's active release, records who authorized it and schedules delivery. A crash between separate writes could expose a release without a history or leave consumers unaware of it. Packs and world snapshots can also share large, unchanged assets across revisions. See [raphael-goetz/atoll/docs/requirements/cms.md](../requirements/cms.md), KR-015–019, and [raphael-goetz/atoll/docs/requirements/maps.md](../requirements/maps.md), MP-022–025.

## Decision

Use `atoll-store` for typed tables, migrations and transactions in embedded **redb**. Store immutable bytes on local disk under their **BLAKE3** digest. Keep references and indexes in the database. One control process owns the embedded store. All other clients go through authenticated operations. The default installation requires no external database, broker or search engine.

1. Stage the bytes, verify the digest and make the blob durable before publishing a reference.
2. In one transaction check the expected revision, change the domain state and write the audit record, retry receipt and outbox entries. An outbox entry is a durable request for work after commit.
3. Deliver committed events by stable ID. Retry failures and deduplicate deliveries. Reclaim unreferenced blobs only after checking in-flight builds, retained releases, snapshots and active consumers.

Add PostgreSQL later behind the same Rust storage traits. Keep domain code independent of database-specific queries and notification mechanisms.

## Consequences

One machine can host the authoritative store. A filesystem write and a database commit have distinct failure points. Interrupted builds can leave unreferenced bytes. Backups must include both a consistent database snapshot and its reachable blobs.

## Alternatives considered

- **PostgreSQL plus a separate broker from day one** offers independent service scaling but adds processes and recovery work to every installation.
- **Mutable files and live notifications** are easy to inspect but need a separate journal to recover an interrupted promotion or missed event.

## Verification

Interrupt a promotion before and after commit. Readers must see either the old release or a complete new one with audit and replayable events. Restore a backup and verify each referenced digest. Run the same conflict, migration and recovery suite on each adapter.

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 9, 61–67, 75 and 97.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
- [raphael-goetz/atoll/docs/requirements/platform.md](../requirements/platform.md), PL-012–017.
- [raphael-goetz/atoll/Cargo.toml](../../Cargo.toml), shared storage dependencies.
- [cberner/redb/README.md](https://github.com/cberner/redb/blob/master/README.md), Rust embedded transactions.
