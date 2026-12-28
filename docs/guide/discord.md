# Link Minecraft and Discord accounts

At the end, a player can type `/link discord` in the game and connect their
Discord account to their character. You do this once for each network. It takes
about 20 minutes.

For messages about reports in a Discord channel, see
[Get notifications in Discord](notifications.md). That needs none of the steps
on this page.

## Account linking

A player gets a code in the game and types it in Discord. Discord signs that
message, and Atoll checks the signature.

### Before you start

You need

- the role **Administrator** or **Owner** in the network,
- an HTTPS address with a valid certificate that reaches Atoll from the
  internet, such as `https://studio.example.com`,
- the right time on the machine that runs Atoll. A difference of more than 60
  seconds is refused,
- a **new** Discord application. An application that already runs a bot would
  stop getting its commands.

At the reverse proxy in front of Atoll, limit the path
`/v1/discord/interactions/` to about 300 requests a minute for each address.
Without that, one stranger can block linking for everybody.
[The endpoint](../architecture/moderation-integrations.md#the-endpoint) says why.

### 1. Create the application

1. Open the [Discord Developer Portal](https://discord.com/developers/applications)
   and create an application. Players see its name.
2. On **General Information**, copy the **Application ID** and the
   **Public Key**.

### 2. Save the public key in Atoll

1. In Studio, open **Settings**, **Connections**, then **Discord and webhooks**.
2. Beside **Discord account linking**, choose **Set up**.
3. Paste the public key, choose **Save key** and confirm.
4. Copy the **Interactions Endpoint URL**. If it does not start with your
   public HTTPS address, replace that part. Keep everything from
   `/v1/discord/interactions/` on.

### 3. Enter the address in Discord

1. On **General Information**, paste the address into **Interactions Endpoint
   URL**.
2. Save. Discord tests the address at once and keeps it only if Atoll answers.
   If it refuses, see [Problems](#problems).

### 4. Register the command

Discord has no page for this step. You send one request from a terminal on your
own computer.

1. In the Developer Portal, open **Bot** and create a token.
2. Replace `<application ID>` below and run the lines. Paste the token when the
   terminal waits. It shows nothing while you paste.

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

3. Reset the token on the page **Bot**. Atoll does not need it.

You can translate the two descriptions. The names `link` and `code` must stay.

### 5. Add the application to your server

Replace `<application ID>`, open this address and choose your server.

```text
https://discord.com/oauth2/authorize?client_id=<application ID>&scope=applications.commands
```

### 6. Try it

1. Join the network and type `/link discord`. You get a code that works for ten
   minutes.
2. In Discord, type `/link` and enter the code. Only you see the answer. It
   names your character.
3. Type `/link discord` in the game again. It shows the end of the ID of your
   Discord account.

A player removes the link with `/link discord remove`.

### What is not proved

A link proves that somebody had both accounts at that moment. It does not prove
that both belong to one person.

- A player who gives away a code is linked to the Discord account of whoever
  types it.
- Somebody can be talked into typing the code of a stranger. They cannot undo
  that in Discord. They should tell your staff the name of the character.

To remove such a link you need the role **Account reviewer** or **Owner**. In
Studio, open **Settings**, **Developer console**, find the player with
`player.lookup`, then run `player.unlink` with the provider `discord`.

### Problems

| What you see | Do this |
| --- | --- |
| The game says that Discord linking is not set up | Save the public key for the network that the player is on. |
| Discord does not accept the address | Save the key in Atoll first. Then open the address in a browser outside your network. The error 405 is right: it shows that Atoll can be reached. A reverse proxy must pass on the body and the headers `X-Signature-Ed25519` and `X-Signature-Timestamp` unchanged. |
| Discord says that the application did not respond | Set the clock of the machine. Atoll logs `Refused a signed Discord interaction` when it is wrong. Then check that the saved key belongs to this application, and the [limit at your proxy](#before-you-start). |
| `This code does not work` | The code is older than ten minutes, was used or was replaced. Get a new one in the game. |
| The command `/link` is missing in Discord | Repeat steps 4 and 5, then restart Discord. |

### Turn it off

In **Discord and webhooks**, choose **Turn off**. Players get no more codes. The
links that exist stay.
