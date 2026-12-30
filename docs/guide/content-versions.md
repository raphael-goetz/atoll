# Go back to an earlier version

You'll restore an older version of your content without changing the
worlds on your servers. Later versions stay in the history.

**You need** an **Administrator** or **Owner** account. Check who is
playing before you publish.

## Go back

1. Open **Content** → **More actions** → **Versions**.
2. Choose the version you want back.
3. Choose **Go back to this version**. For just one item, choose
   **Bring back single things** instead and select it.
4. Check the destination. For example, choose **Prepare restore for Development**.
   This creates a draft. Players still see the current version.
5. [Publish the draft](publish-content.md#publish-it).
6. Open the published version and check **Servers using this version**.

**It worked if the servers you meant to update appear there.** If one
is missing, check whether it follows this destination. A server that
cannot load the new version can keep its old one.

> **Careful.** A server with a saved world, such as survival, may
> restart and disconnect its players. You agree to this when you
> set that server to follow updates.

## Send a version somewhere else

1. Open a version and choose **Send to…**.
2. Under **Where should this version go?**, choose a destination.
3. Choose the matching button, for example **Prepare for Live**.
4. Review the draft and publish it when the team approves.

## What the servers do

Servers that follow a destination load its published content
automatically. The default lobby follows Development. Most changes
can arrive during play. [Which changes are live](../architecture/content-delivery.md#which-changes-are-live)
lists the ones that need new servers.

<a id="pin-or-follow"></a>
## Decide which content a server uses

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

[Sign in](terminal.md#sign-in-and-run-an-operation). Replace `<network>`
with the ID from `atoll ops call network.directory`. For `<group>`, use **Server ID**
under **Technical details** on the server page. If hidden, turn on
**Account** → **Show technical details**.

| You want | Input of `group.content.set` |
|---|---|
| Always the newest version of an environment | `"follow":"dev"`, or `"production"` for live servers |
| The same for a world that is saved | Also `"accept_replacement":true` |
| Stay on the version that runs now | Leave out `follow` |

```sh
atoll ops call group.content.set --review --input \
  '{"network_id":"<network>","group_id":"<group>","follow":"dev"}'
```

- A server in an environment where staff must approve each update cannot follow.
  Update it by hand.
- If you move a server back with `group.rollout.begin` to settings with another
  version of the content, it stops following. Run the command above when it
  should follow again.

[Where the policy
lives](../architecture/content-delivery.md#where-the-policy-lives) has the
details, and [Rollback](../architecture/rollouts.md#rollback) what happens to
the servers.

## Next

- [Publish an item](publish-content.md) walks through review and publication.
- [Restart a server](restart.md) helps you plan a break in play.
