# Checking and publishing packs in Studio

Choose a network. The network of `atoll up` already has all built-in
types. In another network open **Content** and choose **Install built-in types**
as a staff reviewer. This includes [scenes](../development/scenes.md).
Open **Content**, **More actions**, then **Resource pack**. Pick a saved draft or a
retained deployment in the current environment. Java 26.4.1 is the playable
target. Java 1.21.4 is a compiler compatibility profile. Selecting a target
does not change protocol negotiation.

1. Choose **Check pack** to compile the saved graph without altering the
   environment or publishing a ZIP. A draft report gives the edit version.
   Follow **Fix draft entry** to the draft and content ID behind a finding.
   A release is immutable. Its source link opens the authoring entry.
2. Check the target limits, archive sizes, layer order, SHA-1 delivery hashes
   and BLAKE3 storage digests. The comparison uses the preceding release's
   retained build for this target. It counts changed files by their bytes,
   shows up to 32 affected paths and compares block reservations. A missing
   predecessor is reported explicitly. A read of an existing pin uses its
   verified manifest, so changing a draft cannot replace a staged report.
3. For an immutable release, choose **Review private build** and **Build
   privately**. This performs a fresh compilation against that revision,
   verifies all outputs and commits the private pin with the management
   receipt. The compiler runs on a blocking worker. Studio shows the
   active step with indeterminate progress while the request runs. The
   compiler has no reliable per-file completion estimate.
4. Review the private build separately before selecting **Publish ZIPs**.
   Anyone with a download URL can cache a published ZIP. Publication leaves
   the environment head unchanged and moves no server. If a server group
   already uses the release, the plan says so: players who join it from then
   on are offered the pack. Published packs expose
   their ordered URLs and checksums. Viewing a delivery creates no player
   session or game traffic.
5. Under **Session applications**, refresh to read the proxy's recent
   reports. The observer retains up to 512 pushes in memory per connected
   network until restart. A connection has a fresh random session ID.
   The same layer keeps its push ID on every connection, because clients
   store a download under it, so session and push ID together name one row.
   Loaded means the client reported
   successful application of that layer. Other required layers can still
   hold the connection. A detached observer, an empty observation window
   and a declined offer have distinct displays.

## Boundaries

The [operations](../../crates/atoll-ops/src/packs.rs) require scoped
`content.read` for checks, delivery and outcomes. A build also requires
`content.publish`. The existing publication operation uses
`content.publish`. Projected credentials cannot inspect complete draft
graphs, manifests or session telemetry. Private compilation selects only
the authenticated network's Kraken snapshots. A draft uses its saved
overlay on the original release. The compiler uses registered blocks,
items, fonts and HUDs and their supported dependencies. Asset paths come
from namespaced bindings in the frozen artifact catalog. Nothing in the
request can directly name a blob to download or publish.

The [proxy observer](../../crates/atoll-pack/src/host/observations.rs)
records responses only for pushes observed on that release and session.
The callback never waits on the reader. A contended sample can be missed.
The window contains no account names, player IDs, IPs or credentials.
