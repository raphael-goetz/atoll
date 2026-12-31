# Atoll

Atoll runs your Minecraft lobby and games on one Linux or macOS computer.
You make games and manage the network in Studio, a web app that comes with
Atoll. Start with [your first lobby](guide/quickstart.md).

**Pre-alpha.** You need Minecraft Java Edition 26.4.1.
Remote enrollment is experimental. A second machine can register,
but no operation publishes the server executable and configuration it needs
to host a game. Run games on the local machine. Read the
[known issues](STATUS.md#known-issues-and-follow-ups) before bringing in players.

The pages under **Run Atoll** are for people who run a network. Each one is one
job, with the steps to do it. The other parts are for people who work on Atoll
or connect programs to it.

| I want to | Read |
|---|---|
| Try Atoll on my computer | [Try Atoll on your computer](guide/quickstart.md) |
| Play with my friends | [Let your friends in](guide/friends.md) |
| Join from a phone, tablet or Windows | [Let Bedrock players join](guide/let-bedrock-players-join.md) |
| Get help from others | [Invite somebody to help you](guide/invite-helpers.md) |
| Choose who gets in | [Who can join](guide/who-can-join.md) |
| Give my network a name and a picture | [Name and picture in the server list](guide/server-list.md) |
| Put it on a server | [Install Atoll on a server](guide/installation.md) or [in containers](guide/containers.md) |
| Make a game | [Start from a template](guide/make-a-game.md) |
| Send players from the lobby to a game | [Make a lobby menu](guide/menu-actions.md) |
| Give kits or start servers from a menu | [Give a kit or run an operation](guide/menu-buttons.md) |
| Give players something to do every day | [Give players quests](guide/quests.md) |
| Add a map and build in it | [Add a map](guide/maps.md) and [Build in the game](guide/building.md) |
| Use my own models and sounds | [Upload models, textures and sounds](guide/assets.md) and [Publish an item](guide/publish-content.md) |
| Make a mob or a scene | [Publish a mob](guide/publish-creature.md) and [Publish a scene](guide/publish-scene.md) |
| Undo a change of my content | [Go back to an earlier version](guide/content-versions.md) |
| Moderate the network | [Moderate chat and players](guide/moderation.md) |
| Answer players | [Answer players who need help](guide/support.md) |
| Connect Discord | [Get notifications](guide/notifications.md) and [link accounts](guide/discord.md) |
| Give a player their data or erase it | [Answer a privacy request](guide/privacy-requests.md) |
| See when people play | [See when people play](guide/trends.md) |
| Keep a copy of my network | [Set up backups](guide/backups.md) and [restore one](guide/restore.md) |
| Run more servers | [Run more servers on one machine](guide/machine-limits.md) |
| Update or restart Atoll | [Update Atoll](guide/upgrades.md) and [restart](guide/restart.md) |
| Try changes in private | [Try changes on a development server](guide/dev-server.md) |
| Find out why something fails | [Troubleshooting](guide/troubleshooting.md) |

| To work on Atoll or with its API | Read |
|---|---|
| See how the parts fit together | [Architecture overview](architecture/overview.md) |
| Preview the project website or change its pictures | [Static site](development/site.md) and [scene preview](../crates/atoll-voyage/README.md) |
| Call operations over REST, the CLI or MCP | [Management API](api/README.md) |
| Look up what Atoll has to do | [Requirements](requirements/README.md) |
| See measured memory, CPU and tick times | [Benchmarks](architecture/benchmarks.md) |
| Compare what a small server and a network cost | [Cost report](architecture/costs.md) |
| Propose a change or run tests | [Contributing](../CONTRIBUTING.md) and [continuous integration](development/ci.md) |
| Report a security issue | [Private reporting](../SECURITY.md) |
| Check the terms for my game or client | [Licensing](adr/0012-licensing.md) |

Build the book from the repository root with `cargo xtask docs`. The task
installs [mdBook](https://rust-lang.github.io/mdBook/) with `cargo install`
when the pinned version is missing, renders to `target/book` and checks local
links. Links to source files and crate READMEs open the repository at
the revision the book was built from.
