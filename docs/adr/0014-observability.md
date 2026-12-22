# ADR-0014 · Built-in tracing and metrics

**Status** Accepted · **Date** 2026-12-20

## Context

A growing queue can mean slow starts, unavailable seats or a server missing tick deadlines. Operators need those signals on the first machine. At the pin, Pumpkin measures tick duration before the end event. A slow final callback can therefore escape that measurement. See [Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/server/ticker.rs](../../vendor/pumpkin/crates/pumpkin-core/src/server/ticker.rs).

## Decision

Build structured Rust `tracing` and metrics into `atoll` and `atoll-server` through `atoll-observe`. Expose bounded local history in Studio and a protected **Prometheus text endpoint** for optional scraping. No external monitoring stack is required.

| Question | Signals |
| --- | --- |
| Can a server keep up? | Whole tick and phase durations including final callbacks, missed deadlines, chunk work, queue depth, CPU and resident memory |
| Can a player join? | Starting, ready, reserved, occupied and draining capacity, queue age, failed allocations and switch latency |
| Did the change work? | Startup time, exits, deployment progress, active content generation and activation failures |

Correlate traces by operation, deployment and instance generation. Keep unique request IDs in traces, use bounded metric labels and omit personal data and secrets. Collect engine signals through `atoll-pumpkin` ([ADR-0002](0002-pumpkin-integration.md)). Keep profiling hooks available for controlled diagnostics and use `atoll-testkit` for repeatable distro benchmarks.

## Status note, 22 December 2026

The decision stands. This part of it is built:

- `atoll-observe` provides tracing and a metric registry that renders [Prometheus text](../../crates/atoll-observe/src/metrics.rs).
- Node heartbeats carry the tick metrics of each game server and the memory and CPU use of its process. Studio shows memory and tick rate on the instance page, and `node.health` returns the recent samples.
- `atoll-server` and `atoll-proxy` write the text to a file when `ATOLL_STATS_FILE` is set. This is a benchmark hook. Servers that a node starts do not receive the variable.

The Prometheus text endpoint is not built. The [API routes](../../crates/atoll-api/src/lib.rs) contain none and the proxy opens no metrics port, so the scrape checks under [Verification](#verification) cannot run yet. [CL-046](../requirements/cloud.md#recovery-secrets-and-operator-visibility) tracks the export as optional.

## Consequences

Local retention consumes a bounded share of memory and disk. Under pressure, account for dropped telemetry and show stale samples as missing. Keep slow exporters off the tick thread. The durable audit in [ADR-0013](0013-security-and-privacy.md) must survive telemetry loss.

## Alternatives considered

- **Logs only** keep instrumentation simple but make queue trends and tick percentiles difficult to compare.
- **Require an external collector and dashboard** offers longer history across hosts but adds idle services and startup dependencies to a small installation.

## Verification

Run the bot workload with no collector. Add a slow final callback and a stalled consumer, then check tick latency and queue pressure in Studio and the text response. Verify that a blocked scraper cannot delay gameplay and that an unauthorized scrape fails.

## Evidence

- [docs/ROADMAP.md](../ROADMAP.md), steps 9, 16, 21, 28, 30, 71 and 99.
- [docs/architecture/crate-map.md](../architecture/crate-map.md).
- [docs/requirements/platform.md](../requirements/platform.md), PL-007, PL-018 and PL-026.
- [docs/requirements/runtime.md](../requirements/runtime.md), RT-040–044.
- [docs/requirements/cloud.md](../requirements/cloud.md), CL-043–046.
- [prometheus/docs/docs/instrumenting/exposition_formats.md](https://github.com/prometheus/docs/blob/main/docs/instrumenting/exposition_formats.md), Prometheus text format.
