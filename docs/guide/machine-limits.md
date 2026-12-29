# Run more servers on one machine

At the end, Atoll has room for more servers on your machine. You need the role
**Developer**, **Administrator** or **Owner**.

Atoll starts a server only if the machine has enough processor time, memory and
a free port for it. An update needs this room too: the new server starts while
the old one still runs.

## See what is missing

1. In Studio, open **Servers**.
2. Read the line of your machine. `Room for about 4 more servers` means that all
   is well.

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
3. Enter the processor cores and the memory in MiB. 1,024 MiB is 1 GiB. Leave
   some for other programs.
4. Choose **Review changes** and confirm.
5. In the menu beside it, choose **Change overall limit** and do the same. This
   limit counts all machines together, and the smaller one of the two decides.

Running servers stay. If a smaller limit would stop a server, Atoll refuses it
and names the smallest one that fits.

**After this, Atoll does not change the limits by itself any more**, even if you
put more memory into the machine.

## Change the ports

1. In the menu of the machine, choose **Change ports**.
2. Enter **all** ports that the machine may use, for example
   `25600, 25610-25620`. Keep the ports of the servers that run.
3. Choose **Review changes** and confirm.

Only Atoll itself uses these ports. You do not have to open them in your
firewall.

## Without Studio

This gives Atoll eight cores and 12 GiB. `node.list` shows the ID of the
machine.

```sh
atoll ops call network.list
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
