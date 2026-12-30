# Let banned players appeal

A player who cannot join can still ask your team to review a ban. They
use the address and code in the game message. They need a browser, even
one with scripts turned off. They do not need a Studio account.

## Set up the address

Web appeals start **off**. These steps are for a network run with
`atoll up` and account checks on. First arrange for a
[second moderator](moderation.md#who-can-moderate) to review bans.
Nobody can answer an appeal against their own decision.

1. Choose a separate address you control, such as
   `https://appeals.example.org`. Point it at an HTTPS reverse proxy on
   the same computer as Atoll. Give it a valid certificate. Keep Studio,
   the management API and the appeal port behind your firewall.
2. On that address forward only **GET** and **POST** for exactly
   `/appeal` to `http://127.0.0.1:8082/appeal`. Reject other paths and
   requests with a query string. Leave the address bar on HTTPS. Do not
   host other pages or scripts on this address.
3. Pass the public `Host` and the browser's `Origin` through unchanged.
   **Replace** any incoming `X-Real-IP` with the IP address of the client
   connected to the proxy. Use one address without a port. This setup
   assumes the browser connects directly to that proxy. If you cannot
   trust the address it supplies, leave appeals off.
4. Turn off caching, request and response recording, and access logs for
   this page. Limit the body to 12 KiB, set connection and header timeouts
   and limit concurrent connections at the proxy.
5. Add both options to your usual start command. Replace the example
   address with yours. Leave out the path and the default HTTPS port.

```sh
atoll up --listen-appeals 127.0.0.1:8082 --appeal-origin https://appeals.example.org
```

Keep your other options, including `--friends` if you already use it.
The appeal port must be a fixed loopback port. The options cannot be used
with `--offline-dev`. Only the HTTPS port needs to be public for this page.

From a phone on a different connection, open the address with `/appeal`
at the end. You should see **Appeal a ban** or **Einspruch gegen eine
Sperre**. A made-up code should show an error on the same page. Opening
the bare address or `/studio` must give a missing page. If you see Studio,
close public access and check which port the proxy uses.

## What the player does

1. Try to join. Copy the address and the three groups of four characters
   next to **Code**. Keep the message private. Anyone with the code can
   send the appeal and read the team's answer.
2. Open the address, enter the code and choose **Check code**. Check the
   network address, reason and end time. Times use UTC.
3. Say what happened in up to 1,000 characters. Leave out other people's
   names, passwords and contact details. Choose **Send appeal**.
4. Look for **Waiting for an answer**. Choose **Check again** later or
   return with the same code. If sending was interrupted, check the code
   before writing again.

Trying to join again shows the same code while the ban lasts. Each ban
has its own code. Someone blocked only because they share an address
with a banned account needs another way to reach you.

## What the team does

1. Open **Players** → **Inbox** and choose the appeal. The message
   **Sent on the web by someone with the code** tells you that the
   sender's identity is uncertain. Check the evidence in the report.
2. Under **Your answer**, choose **Keep the ban**, **Shorten the ban**
   if offered, or **Take back the ban**. If shortening it, choose
   **Time left from now**.
3. Put private details in **Why (only the team sees it)**. In **Answer
   to the player**, explain the decision without names or private notes.
   Treat the original **Reason shown to the player** the same way.
4. To ask for more information while keeping or shortening the ban,
   select **Allow one more appeal with this code**. It is off by default
   and only available once, as long as the ban has not ended.
5. Choose the button for your decision, review the result and confirm.
   Studio claims an open report for you. [Moderator limits](moderation.md#who-can-moderate)
   still apply.

The player sees the answer and any new end time. After a lift, they can
try to join again. Other bans or entry rules can still block them.
The code then shows just the end of the ban and any lift reply for up
to a day. A ban that runs out on its own stops accepting the code at
its end time.

## Turn it off

Remove both options on the next start and remove the public forwarding
rule. Existing appeals stay in the Inbox. Turning the page off does not
revoke codes for active bans. See [retention and erasure](../architecture/appeals.md#retention-and-erasure).
