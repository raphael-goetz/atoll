# Go back to an earlier version

At the end, your servers use an earlier version of your content again. You need
the role **Administrator** or **Owner**. The worlds of your servers do not
change.

## Go back

1. In Studio, open **Content**, then **More actions**, then **Versions**.
2. Choose the version that you want back.
3. Choose **Go back to this version** and confirm. Players keep the current
   version for now.
4. [Publish](publish-content.md#publish-it) the change that this made.

The later versions stay in the history, so you can also go forward again.

To bring back only some things, such as one item, choose **Bring back single
things** in step 3 and select them. Everything else keeps its current version.

To use a version somewhere else, for example on your live servers, choose **Send
to…** and the place.

## What the servers do

Servers take a published version by themselves, if they follow your content. The
lobby of `atoll up` does.

- Most changes appear while people play. The others need new servers. [Which
  changes are live](../architecture/content-delivery.md#which-changes-are-live)
  has the list.
- **A server with a world that is saved, such as survival, may restart, and its
  players are disconnected.** You allow this once, when the server starts to
  follow your content.
- If a new version does not work on a server, the server keeps the old one.
  **Servers using this version** on the page of the version shows which one each
  server has.

<a id="pin-or-follow"></a>
## Decide which content a server uses

You need the ID of the network and of the server. The server page shows it as
**Server ID** under **Technical details**.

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
