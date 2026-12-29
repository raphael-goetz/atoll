# Link Minecraft and Discord accounts

At the end, a player can type `/link discord` in the game and connect their
Discord account to their character. You do this once for each network. It takes
about 20 minutes.

For messages about reports in a Discord channel, see [Get notifications in
Discord](notifications.md). That needs none of the steps on this page.

## Account linking

A player gets a code in the game and types it in Discord. Discord signs that
message, and Atoll checks the signature.

### Before you start

You need

- the role **Administrator** or **Owner** in the network,
- a domain whose name leads to the machine that runs Atoll, such as
  `atoll.example.com`,
- a web server on that machine, such as Caddy. The [next
  part](#open-one-path-to-the-internet) has its settings,
- the right time on the machine that runs Atoll. A difference of more than 60
  seconds is refused,
- a **new** Discord application. An application that already runs a bot would
  stop getting its commands.

The command in step 4 needs a terminal of Linux, macOS or WSL on Windows.

### Open one path to the internet

Atoll listens only on its own machine. Discord has to reach one path of it, so a
web server forwards **only** `/v1/discord/interactions/`. **Forward nothing
else: the rest is Studio and must stay closed.**

1. [Install Caddy](https://caddyserver.com/docs/install) on the machine that
   runs Atoll.
2. Open the TCP ports 80 and 443 in the firewall. Caddy needs them to get the
   certificate by itself.
3. Write this into `/etc/caddy/Caddyfile`, with your own domain.

   ```text
   atoll.example.com {
       handle /v1/discord/interactions/* {
           reverse_proxy 127.0.0.1:8080
       }
       handle {
           respond 404
       }
   }
   ```

4. Run `sudo systemctl reload caddy`.
5. Open `https://atoll.example.com/` in a browser. It must show an error 404 and
   not Studio.

<a id="limit-requests"></a>
Also limit this path to about 300 requests a minute for each address, if your
web server can. Without that, one stranger can block linking for everybody, but
nothing else. Caddy needs an extra module for it, nginx has it built in as
`limit_req`. [The
endpoint](../architecture/moderation-integrations.md#the-endpoint) says why.

### 1. Create the application

1. Open the [Discord Developer
   Portal](https://discord.com/developers/applications) and create an
   application. Players see its name.
2. On **General Information**, copy the **Application ID** and the
   **Public Key**.

### 2. Save the public key in Atoll

1. In Studio, open **Settings**, **Connections**, then **Discord and webhooks**.
2. Beside **Discord account linking**, choose **Set up**.
3. Paste the public key, choose **Save key** and confirm.
4. Copy the **Interactions Endpoint URL**. Replace everything before
   `/v1/discord/interactions/` with your own address, such as
   `https://atoll.example.com`. Keep the rest.

### 3. Enter the address in Discord

1. On **General Information**, paste the address into **Interactions Endpoint
   URL**.
2. Save. Discord tests the address at once and keeps it only if Atoll answers.
   If it refuses, see [Problems](#problems).

### 4. Register the command

Discord has no page for this step. You send one request from a terminal on your
own computer.

1. In the Developer Portal, open **Bot** and create a token.
2. Replace `<application ID>` below. Run the entire block in Bash or Zsh.
   At the prompt, paste the token and press Enter. The shell hides it and
   sends the header to curl through standard input, keeping the token out
   of the process arguments.

   ```sh
   (
     set +x
     set +a
     unset DISCORD_BOT_TOKEN
     builtin printf 'Bot token: ' >&2
     IFS= read -rs DISCORD_BOT_TOKEN || exit 1
     builtin printf '\n' >&2
     builtin printf 'Authorization: Bot %s\n' "$DISCORD_BOT_TOKEN" |
       curl -q --header @- "https://discord.com/api/v10/applications/<application ID>/commands" \
         -H "Content-Type: application/json" \
         -d '{
           "name": "link",
           "description": "Link your Minecraft character",
           "options": [{
             "type": 3, "name": "code", "required": true,
             "description": "The code from /link discord in the game"
           }]
         }'
   )
   ```

3. Reset the token on the page **Bot**, even if the request failed. Atoll
   does not need it.

You can translate the two descriptions. The names `link` and `code` must stay.

### 5. Add the application to your server

Replace `<application ID>`, open this address and choose your server. The
application needs no permissions.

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
Studio, open **Settings**, **Developer console** and find the player with
`player.lookup`. Then open `player.unlink`. Enter the answer as `reference` and
`discord` as `provider`.

### Problems

| What you see | Do this |
| --- | --- |
| The game says that Discord linking is not set up | Save the public key for the network that the player is on. |
| Discord does not accept the address | Save the key in Atoll first. Then open the address in a browser outside your network. The error 405 is right: it shows that Atoll can be reached. The web server must pass on the body and the headers `X-Signature-Ed25519` and `X-Signature-Timestamp` unchanged. |
| Discord says that the application did not respond | Set the clock of the machine. Atoll logs `Refused a signed Discord interaction` when it is wrong. Then check that the saved key belongs to this application, and the [limit at your web server](#limit-requests). |
| `This code does not work` | The code is older than ten minutes, was used or was replaced. Get a new one in the game. |
| The command `/link` is missing in Discord | Repeat steps 4 and 5, then restart Discord. |

### Turn it off

In **Discord and webhooks**, choose **Turn off**. Players get no more codes. The
links that exist stay.
