# Run more servers on one machine

You'll find out why a server can't start and make room for it. An update
can need space for two copies while the new one starts.

**You need** the **Developer**, **Administrator** or **Owner** role.

## See what is missing

1. In Studio, open **Servers**.
2. Read the line for your machine. **Room for about 4 more servers** is an
   estimate based on the bundled lobby. A larger game may need more memory
   or processor time.

If there is no room, the line names the reason and what helps:

| Text | What it opens |
|---|---|
| **Give Atoll more memory**, **Change processor limits** | The limits of the machine |
| **Change ports** | The ports for servers |
| **Check machines** | The page **Machines**. Look for a machine with **No new servers**. |

You can also stop a server that nobody needs. Atoll then continues by itself.

## Change the limits

Do this only if the machine really has more to give.

1. In Studio, open **Servers** and choose the name of the machine.
2. Choose **Change limits**.
3. Set **Processor limit** in cores and **Memory limit** in MiB. 1,024 MiB is 1 GiB.
4. Check **Processor kept for other work** and **Memory kept for other work**.
   These amounts come out of the totals you just entered.
5. Choose **Review changes**.
6. Confirm the named machine, for example **Change limits for local**.
7. If the network limit also blocks the server, choose **Change overall limit**
   from the menu. It covers all machines together. Both limits must allow the change.

Running servers stay. If a smaller limit would stop a server, Atoll refuses it
and names the smallest one that fits.

**After this, Atoll does not change the limits by itself any more**, even if you
put more memory into the machine.

## Change the ports

1. In the menu of the machine, choose **Change ports**.
2. Under **Game ports**, enter **all** ports that the machine may use, for example
   `25600, 25610-25620`. Keep ports for running servers and their replacements.
3. Choose **Review changes** and confirm.

Only Atoll itself uses these ports. You do not have to open them in your
firewall.

**It worked if the waiting server starts and the warning clears under Servers.**
If it still waits, check both limits and look for **No new servers** on the machine.

## Without Studio

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`. For example, `atoll up` becomes
`cargo run --locked -p atoll -- up`. Keep any options that follow.

[Sign in](terminal.md#sign-in-and-run-an-operation). Run one command at a time.
Use `network.directory` to replace `<network>` and `node.list` to replace `<node>`.
These example limits reserve half a core and 256 MiB from eight cores and
12 GiB. That leaves 7.5 cores and 12,032 MiB for servers.

```sh
atoll ops call network.directory
atoll ops call node.list --input '{"network_id":"<network>"}'
atoll ops call network.resources.set --review --input '{
  "network_id":"<network>",
  "budget":{"cpu_millis":8000,"memory_mib":12288},
  "headroom":{"cpu_millis":500,"memory_mib":256}
}'
atoll ops call node.resources.set --review --input '{
  "network_id":"<network>","node_id":"<node>",
  "capacity":{"cpu_millis":8000,"memory_mib":12288},
  "headroom":{"cpu_millis":500,"memory_mib":256}
}'
```

`node.ports.set` changes the ports. `atoll up --game-ports 25600-25631` adds
some at the next start.

[Limits of the machine](../architecture/service-units.md#limits-of-the-machine)
says how Atoll counts.

## Next

- [Restart a server](restart.md) explains when two copies run together.
- [Let players in](open-a-game.md) sets how many game servers start.
