# Discord

Atoll uses Discord for two separate things. Both are optional and off by
default, and Atoll works fully without them.

| Feature | Needs |
| --- | --- |
| [Notifications](#notifications) about cases and appeals in a channel | A webhook address of that channel |
| [Account linking](#account-linking), so players connect their Discord account | A Discord application of your network, and a public HTTPS address of Atoll |

No bot runs inside Atoll, and Atoll never asks for a bot token.

## Notifications

1. In Discord, open the channel's settings, then **Integrations** and
   **Webhooks**, create a webhook and copy its address. The address is a secret.
2. Run `webhook.create` with that address, `format: "discord"`, a description
   that names the channel, and the events you want, for example `case.opened`
   and `appeal.filed`.
3. Look at **Integrations** in Studio. It shows each destination, its state and
   the last failed deliveries.

A notification contains the category, the priority, a short case reference and,
if you set `studio_url`, a link that requires sign-in. If Discord does not
answer, the case is still complete in Studio.

## Account linking

A player types `/link discord` in the game and gets a code. They enter it in the
`/link` command of your Discord application. Discord signs that command, and
Atoll checks the signature. [How it works](../architecture/moderation-integrations.md#linking-a-minecraft-player-to-discord)
says what this proves.

The update to this version removes all links that an earlier version stored,
because they never proved who owns the Discord account; players link again. Going
back to the earlier version means restoring the
[backup taken before the update](upgrades.md#steps).

### Before you start

- Atoll must be reachable from the internet at an HTTPS address with a valid
  certificate, such as `https://studio.example.com`. Discord accepts no other.
- The clock of the host must be right. Atoll refuses commands that are more than
  60 seconds old.
- You need the role `admin` or `owner` in the network.
- Use a new Discord application for this. Once an application has an endpoint
  address, Discord sends its commands there and no longer to a bot that uses the
  same application.

### 1. Create the application

1. Open the [Discord Developer Portal](https://discord.com/developers/applications)
   and create an application. Players see its name when they use the command.
2. On **General Information**, copy the **Application ID** and the
   **Public Key**. The public key has 64 characters and is not a secret.

### 2. Save the public key in Atoll

1. In Studio, choose the network and open **Integrations**.
2. Paste the public key, review the change and apply it.
3. Copy the address shown as **Interactions Endpoint URL**. It ends with
   `/v1/discord/interactions/` and the ID of your network.

`discord.configure {public_key}` does the same from a script, and `discord.get`
shows the path. The change needs the confirmation of a signed-in staff member.

### 3. Enter the address in Discord

On **General Information**, paste the address into **Interactions Endpoint URL**
and save. Discord sends a test at once and saves the address only if Atoll
answers correctly. If it refuses the address, see
[Problems](#problems).

### 4. Register the command

Discord has no page for this. Send one request from your own computer. It needs
a bot token of the application, which you create on the page **Bot**. Do not give
the token to Atoll. Reset it afterwards if you do not need it.

```sh
read -rs DISCORD_BOT_TOKEN
curl -X POST "https://discord.com/api/v10/applications/<application ID>/commands" \
  -H "Authorization: Bot $DISCORD_BOT_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "name": "link",
    "description": "Link your Minecraft character",
    "options": [{
      "type": 3, "name": "code", "required": true,
      "description": "The code from /link discord in the game"
    }]
  }'
unset DISCORD_BOT_TOKEN
```

The names `link` and `code` must stay as they are. You can translate the
descriptions.

### 5. Add the application to your server

Open this address and choose your server. The application needs no permissions.

```text
https://discord.com/oauth2/authorize?client_id=<application ID>&scope=applications.commands
```

### 6. Try it

1. Join the network and type `/link discord`. You get a code.
2. In Discord, type `/link` and enter the code. Only you see the answer.
3. Type `/link discord` in the game again. It now shows the end of the linked
   account's ID.

A player removes the link with `/link discord remove`. Staff with
`players.links` use `player.unlink`.

### Problems

| What you see | Check |
| --- | --- |
| The game says that Discord linking is not set up | Save the public key for the network the player is on. |
| Discord does not accept the address | Save the key in Atoll first. Open the address from outside your network. It must use HTTPS, and a reverse proxy must pass on the body and the headers `X-Signature-Ed25519` and `X-Signature-Timestamp` unchanged. |
| Discord says that the application did not respond | The log says `Refused a signed Discord interaction` if the clock of the host is wrong. Otherwise check that the saved key belongs to this application. |
| "This code does not work" | The code is older than ten minutes, was used, or was replaced by a newer one. Get a new one in the game. |
| The command `/link` is missing in Discord | Repeat steps 4 and 5, then restart the Discord app. |

### Turn it off

Choose **Turn off** under **Integrations** in Studio. The endpoint then answers
404 and the game gives out no codes. Existing links stay until a player or staff
remove them.
