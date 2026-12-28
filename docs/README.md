# Atoll

Atoll is a free, Rust-only game maker for Minecraft Java Edition servers and
networks. One executable runs a lobby, a proxy with limbo, the control plane,
Studio and MCP on one machine, with embedded storage and no paid services.
Teams add nodes when they outgrow that machine.

This book collects the project documentation in one place. The pages under
**Run Atoll** are written for operators. The other parts are the existing
architecture, requirements, API and development documents, included where
they live in the repository.

| Start with | When you want to |
|---|---|
| [Quickstart](guide/quickstart.md) | Go from a download to a running lobby and Studio in a few commands. |
| [Who can join](guide/who-can-join.md) | Keep strangers out, invite friends or close the network for a while. |
| [Installation](guide/installation.md) | Verify a release, install it as a service or run it in containers. |
| [Build in the game](guide/building.md) | Open a map as a project, select, fill, copy and undo. |
| [Upgrades and backups](guide/upgrades.md) | Replace the executable or keep a copy of the data directory. |
| [Troubleshooting](guide/troubleshooting.md) | Fix ports in use, a missing owner account or a blocked start. |
| [Architecture overview](architecture/overview.md) | Understand the topology, the data flows and the crate map. |
| [Benchmarks](architecture/benchmarks.md) | See measured memory, CPU and tick times, with met and missed targets. |
| [Cost report](architecture/costs.md) | Compare what a small server costs with what a network needs. |
| [Requirements](requirements/README.md) | Check the numbered MUST, SHOULD and COULD items for each domain. |
| [Management API](api/README.md) | Call operations over REST, the CLI or MCP. |

Build the book from the repository root with `cargo xtask docs`. The task
installs [mdBook](https://rust-lang.github.io/mdBook/) with `cargo install`
when the pinned version is missing, renders to `target/book` and fails on any
broken link. Links to source files and crate READMEs open the repository at
the revision the book was built from.
