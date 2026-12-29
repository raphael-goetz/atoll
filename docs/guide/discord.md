# Link Minecraft and Discord accounts

Players will be able to link a character by getting a code in Minecraft
and entering it in Discord. Set this up once for each network.

**You need** an **Administrator** or **Owner** account, a domain pointing
to your server, a web server such as Caddy and a new Discord application.
Register the command from a Bash or Zsh terminal on Linux, macOS or
Windows with WSL.

For alerts in a staff channel, use [Discord notifications](notifications.md).
They work without account linking.

## Account linking

Discord signs the message containing the code. Atoll checks the signature
and refuses a clock difference of more than 60 seconds. Check your
server clock before starting.

> **Careful.** Use a separate application. Changing the address on an
> existing bot can redirect its commands away from it.

### Open one path to the internet

With the default setup, Studio listens on the server itself. Let Discord
reach only the path starting with `/v1/discord/interactions/`. Keep
Studio private. The example uses Caddy on the same Linux machine as Atoll.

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

### Limit requests

Atoll sees the web server's address for every request. That means one
person can use up the shared allowance and stop other players linking
accounts. Set a limit for each client address on this path at the web
server. Keep it below [Atoll's shared limit](../architecture/moderation-integrations.md#the-endpoint)
of 600 requests a minute. For example, try 300 per minute per address.

### 1. Create the application

1. Open the [Discord Developer
   Portal](https://discord.com/developers/applications) and create an
   application. Players see its name.
2. On **General Information**, copy the **Application ID** and the
   **Public Key**.

### 2. Save the public key in Atoll

1. In Studio, open **Settings**, **Connections**, then **Discord and webhooks**.
2. Beside **Discord account linking**, choose **Set up**.
3. Paste the key into **Application public key**.
4. Choose **Save key**.
5. Confirm with **Save Discord application**.
6. Copy the **Interactions Endpoint URL**. Replace everything before
   `/v1/discord/interactions/` with your own address, such as
   `https://atoll.example.com`. Keep the rest.

### 3. Enter the address in Discord

1. On **General Information**, paste the address into **Interactions Endpoint
   URL**.
2. Save. Discord tests the address at once and keeps it only if Atoll answers.
   If it refuses, see [Problems](#problems).

### 4. Register the command

Send one request from a terminal on your computer. Keep the bot token
private. Atoll needs only the public key.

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

1. Join the network and type `/link discord`. The code works once for
   ten minutes. Asking for a new code replaces the old one.
2. In Discord, type `/link` and enter your code. The private answer
   names your character.
3. Type `/link discord` again in the game.

**It worked if Minecraft shows the last four digits of your Discord ID.**
Use `/link discord remove` in the game to unlink it.

### What is not proved

A link shows that a Discord user entered a valid code. Players can pass
codes to each other. Never use a link alone as proof that one person
owns both accounts.

If someone entered a stranger's code, they cannot undo the link in
Discord. Ask for the character's current name. As an **Account reviewer**
or **Owner**, remove the link this way.

1. Select the network in Studio.
2. Open **Settings** → **Developer console**.
3. Open `player.lookup` and enter the exact current `name`.
4. Choose **Run query** and copy the player reference.
5. Open `player.unlink` and paste it into `reference`.
6. Set `provider` to `discord`.
7. Choose **Review change**.
8. Check the character and choose **Apply player.unlink**.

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

## Next

- [Get notifications in Discord](notifications.md) sends reports to a staff channel.
- [Answer players](support.md) gives players a private way to report a mistaken link.
