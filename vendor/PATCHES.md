# Pumpkin patch log

The upstream baseline for `vendor/pumpkin` is `Pumpkin-MC/Pumpkin` at
`d93303e89fb90750181d11867d7492383399a1c2`.

Record one row per patch in commit order. Use a stable ID, name the hook, list
paths relative to `vendor/pumpkin`, and explain why Atoll needs the change.
Update the upstream status as the patch is proposed, merged or retired.

| ID | Hook | Files | Upstream status | Reason |
|---|---|---|---|---|
| P001 | H1 · Instance paths and settings | `crates/pumpkin-core/src/{server/{host,mod,server_test_manager},logging,telemetry,data/{mod,banned_ip,banned_player,op,usercache,whitelist,datapack/mod},command/{mod,context/command_source,commands/{datapack,whitelist}},net/java/play/test_instance_block_action}.rs` | not yet proposed | Resolve world, telemetry identity and access-list reads, reloads and writes against the owning instance. Let hosts load configuration and construct a rotating log sink under separate roots. Read console policy from the command's server. |
| P002 | H1 · Executor budgets | `crates/pumpkin-core/src/server/{executors,host,mod}.rs`, `crates/pumpkin-world/src/{level,chunk/io/{mod,pool,file_manager},chunk_system/{schedule,worker_logic},generation/structure/placement}.rs` | not yet proposed | Give the host fixed simulation, compute, generation and region I/O pools shared across dimensions. Preserve automatic sizing for standalone servers. |
| P003 | H1 · Staged lifecycle and shutdown | `crates/pumpkin-core/src/{lib,net/management/{handlers,mod},server/{host,mod,ticker},world/mod}.rs` | not yet proposed | Separate preparation, world loading, binding and ticker start. Signal readiness after a complete tick, report failures after teardown and release world references that retain workers. |
| P004 | H2 · Subsystem capabilities | `crates/pumpkin-core/src/{server/{host,mod},world/{mod,time,weather},entity/player}.rs`, `crates/pumpkin-world/src/{level,chunk_system/schedule}.rs` | not yet proposed | Apply immutable per-instance limits to chunk persistence and automatic daylight and weather changes. Refuse conversion when chunk saving is disabled. |
| P005 | H2 · Pre-tick command queue | `crates/pumpkin-core/src/{lib,server/{ticker,ticker/hooks}}.rs` | not yet proposed | Admit host work without blocking, reject excess commands and execute one bounded FIFO batch before each simulation tick. |
| P006 | H10 · Post-tick observation | `crates/pumpkin-core/src/server/{ticker,ticker/hooks}.rs` | not yet proposed | Include end callbacks in total tick work and publish phase timings, scheduling delay, deadline misses, queue depth, players, loaded chunks and entities. |
