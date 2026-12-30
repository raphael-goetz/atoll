# Ask Tern

Tern, the assistant in Studio, can draft an item, mob or menu. You review
each proposal. Only a person can approve it for publication. Tern is off
by default and has only been tested with prepared answers.

**You need** a [running network](quickstart.md) and a provider that supports
OpenAI's chat format. Sign in as **Administrator** or **Owner** for a remote
provider. A local provider needs an **Owner** of the whole installation.

## Turn Tern on

1. In Studio, open **Settings**, then **Connections**, then **Tern**.
   Choose **Turn Tern on**.
2. Choose **Local endpoint** for a model server you run yourself. Studio
   suggests `http://127.0.0.1:11434/v1`. No key is needed. For a remote
   provider, choose **OpenAI-compatible endpoint** and use HTTPS.
3. Enter the **Base address** without `/chat/completions` and the **Model name**.
   For a remote provider, enter its **API key**. Atoll sends it to the
   provider to sign in, stores it encrypted and never shows it again.
4. The **Token budget** starts at 200,000 tokens for the whole network,
   including the moderation helper. For remote use, open **Budget and sharing**.
   Set **Cost budget** above zero. Enter the provider's prices per million
   prompt and answer tokens in the same currency as your budget.
5. Choose **Save**, check what you'll share and choose **Save Tern settings**.
   Choose **Try it**. This spends a few tokens. Look for **Connection works**.

> **Careful.** The default cost budget of zero blocks remote requests.
> Once you raise it, leaving both prices at zero means only the token
> budget limits use. The provider can still charge you.

## What the provider sees

Tern sends its instructions, your message and, for drafts, the rules for
each field. A correction includes the rejected answer and why it failed.
Leave passwords and private player details out of your message.

- **Item** drafts can include names, types and hashes of up to 40 library
  files. Tern never sends the files themselves.
- **Mob** drafts need a published model. Tern can share its name. It always
  sends the IDs of drops you choose. A local provider gets their keys too.
- **Menu** drafts need published items for icons. A local provider gets up
  to 40 item IDs and keys. For a remote provider, include each item's
  `cnt_` ID from **Technical details** in your message.

Only local providers get the library list and model name by default.
Tick **Send names of library files** to share these with a remote provider.
[Moderation](../architecture/moderation-integrations.md#what-leaves-the-server)
has separate rules for sharing reports and chat.

## Make your first draft

Open **Tern** in the top bar. **Ask** answers questions. **Operate** proposes
one change you have permission to make. Neither applies changes for you.

You can close Tern between reviews and reopen it to continue. Closing the
panel keeps the conversation and any proposal in memory. A running request
continues. Reloading Studio, switching networks or signing out clears the
conversation and any proposal you haven't applied.

1. Choose **Draft**, then **Item**. Leave **Environment** at `dev`.
2. Try “Make a gold nugget called Parkour Medal. Keep its usual look.”
   Choose **Send**. Read the proposal, assumptions and open questions.
3. Choose **Review change**, then **Open draft**. This makes an empty
   draft. Read the second proposal, choose **Review change** again and
   confirm **Stage entry** to add the item.
4. Follow **Open the staged item in the item editor** and check the item.
   In Tern, choose **Verify**, select the draft and choose **Check draft**.
   This tests the resource pack and runs the review checks without calling
   the provider. Fix any problems and check again.
5. In the editor, choose **Publish 1 change**. Read **What changed** and
   **What players will see**. If Studio asks for review, choose **Request
   review** and have another reviewer choose **Approve**. Choose **Review
   and publish** and confirm. The starting lobby follows `dev`.

**It worked if you can give yourself the published medal in the lobby.**

## Use your own AI client

A client that supports MCP can use Atoll tools even with Tern off.
`atoll up` already starts the MCP listener. In the
[read-only setup](../architecture/ai.md#start-with-a-read-only-delegation),
start at step 2 and use your Studio address for the server.
Give the client only its own limited token. Have it start
`atoll mcp --profile build` and ask it to call `system_info`.

## Next

- [Publish an item](publish-content.md) and hold it in Minecraft.
- [Publish a mob](publish-creature.md) with your own model.
