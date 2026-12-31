# Cost report

## Two minutes with 200 bots on a desktop

**An earlier Atoll build used 1.06 CPU threads and 1,666 MiB of combined
resident memory with 200 bots.** This [two-minute step](benchmarks.md#the-network)
ran once on 26 December 2026 on four desktop threads with about 24 GB
available. The lobby, two arenas and survival shared the host with the bot
driver on separate CPUs. Shared pages can count more than once. Studio used
a placeholder bundle.

**Both hosting sizes and the price difference are projections.** Applying the
assumptions below to the offers available that day gives monthly estimates
of €12.29 for Atoll on 8 GB and €33.78 for Paper with Velocity on 24 GB. Neither setup
was tested on a VPS. The minimum memory for Paper and Velocity was never
measured. Both networks might fit on the same host size at the same price.
The [rented-host test](../requirements/cloud.md#cl-050-single-host-fixture)
and the [full comparison](../requirements/cloud.md#cl-051-planning-fixture)
remain open.

| | Atoll desktop measurement and hosting estimate | Paper and Velocity projection |
|---|---|---|
| Processes | One `atoll up` with proxy and control plane, four servers with monitors, one node | Velocity and four Paper servers |
| CPU threads at 200 bots | 1.06 ([network table](benchmarks.md#the-network), row with 200 bots) | About 2.6: 1.06 × 2.4 |
| Memory, 2 GB heap per Paper server | 1,666 MiB in use, same row | 11.0 GiB, from the memory measured per process |
| Memory, 4 GB heap per Paper server | | 19.5 GiB |
| Projected host sizes from the price table | 4 vCPU, 8 GB | 16 GB with 2 GB heaps, 24 GB with 4 GB heaps |

### How the Paper estimates were calculated

- **Factor 2.4.** Velocity with two Paper servers used 21.34 CPU ms per player-second and Atoll's
  two-server setup used 8.88 with 100 bots in [one historical round](performance.md#atoll-against-paper-and-velocity).
  Atoll ran on normal difficulty, Paper on peaceful. Only Atoll's bots died
  and respawned. They moved more often, and the driver could not decode
  25.8 to 30.2 % of packets from Paper and Velocity. That workload differed
  from the four-server test. The 2.6 threads are a rough extrapolation.
  A longer Java warm-up may change the result. The rounds [on two threads](performance.md#the-same-network-on-two-cpu-threads)
  gave a factor of 2.3 between the medians with 100 bots.
- **Heap.** 2 GB is what the comparison used. 4 GB is the start command in PaperMC's
  [getting started][paper-start]. Its page on [startup flags][paper-flags] recommends
  at least 6 to 10 GB "no matter how few players"; four such servers fit no size in the table.
  Velocity gets 512 MB, or 1 GB as in [its start command][velocity-start] in the case with 4 GB.
- **Beside the heap** a Paper server used about 600 MiB and Velocity about 200 MiB in the comparison.
- **Players.** That Paper holds 200 players in this shape was not tested. On two CPU threads, Velocity
  with two Paper servers [was too slow with 150 bots](performance.md#the-same-network-on-two-cpu-threads).

[paper-start]: https://docs.papermc.io/paper/getting-started/
[paper-flags]: https://docs.papermc.io/paper/aikars-flags/
[velocity-start]: https://docs.papermc.io/velocity/getting-started/

Projected cost per 1,000 connected player-hours over 730 hours with 200, 100 or 50
players online on average:

| Server | € per month | Full | Half | Quarter |
|---|---:|---:|---:|---:|
| **Atoll:** OVHcloud VPS-2, 8 GB | 12.29 | €0.08 | €0.17 | €0.34 |
| **Atoll:** netcup VPS 1000, 8 GB | 20.40 | €0.14 | €0.28 | €0.56 |
| **Atoll:** Hetzner CPX32, 8 GB | 43.54 | €0.30 | €0.60 | €1.19 |
| **Paper**, 2 GB heaps: netcup VPS 2000, 16 GB | 37.96 | €0.26 | €0.52 | €1.04 |
| **Paper**, 2 GB heaps: Hetzner CPX42, 16 GB | 84.95 | €0.58 | €1.16 | €2.33 |
| **Paper**, 2 or 4 GB heaps: OVHcloud VPS-4, 24 GB | 33.78 | €0.23 | €0.46 | €0.93 |

**Limits of these projections**

- With a 1 GB heap per Paper server and the same memory outside each heap,
  the total would be about 7.0 GiB. Only half of it was tested: Velocity and two Paper servers
  with 1 GB heaps [carried 100 bots](performance.md#the-same-network-on-two-cpu-threads) in 3.5 GiB.
- Sustainable concurrency on a VPS is unknown. The longest desktop trials ran
  for [30 minutes](benchmarks.md#thirty-minutes) with 100 bots. The first lost
  two connections and the second lost none. The two-minute steps met the
  measured targets up to 400 bots. The proxy connection limit stopped the next
  step before the machine's limit was known.
- The comparison used a view distance of 4 chunks. Players may see more, move more or stay longer.
- Paper supports Bukkit plugins. Atoll cannot run them. The Atoll test included
  a control plane, a match queue and a placeholder for Studio. The Paper setup
  lacked those services.
- The unmodified engine, which CL-051 also asks for, was not measured.
- Extrapolating the short runs to a month gives about 12 TB for 200 bots, within the
  limits in the table below. With 400 it would be about 42 TB, more than the 20 TB that Hetzner includes.

## What has to be rented

A provider rents fixed sizes. A network that uses 3 GiB still pays for the server
it runs on. The target in [the vision](../vision.md) is one server with at most
4 virtual CPUs and 8 GiB for €20 a month or less, with everything the
network needs.

List prices in euros per month, read on 26 December 2026. The bold column estimates
what a private customer in Germany would have paid without a long contract,
including 19 % VAT and a daily backup.

| Size | Product | Without VAT | With VAT | Daily backup, with VAT | **Total** | Traffic | Source |
|---|---|---:|---:|---:|---:|---|---|
| 4 vCPU, 8 GB | OVHcloud VPS-2 2027 | 8.49 | 10.10 | 2.19 | **12.29** | Unlimited, 1 Gbit/s | [Page][ovh], [catalogue][ovh-api] |
| 4 vCPU, 8 GB | netcup VPS 1000 G12.5 | 14.02 | 16.68 | 3.72 | **20.40** | Flat rate, slowed above 2 TB a day | [List][nc], [product][nc-1000] |
| 4 vCPU, 8 GB | Hetzner CPX32 | 30.49 | 36.28 | 7.26 | **43.54** | 20 TB | [Page][hz-cpx], [backup][hz-backup] |
| 4 vCPU, 8 GB | Hetzner CX33, not available that day | 8.99 | 10.70 | 2.14 | **12.84** | 20 TB | [Page][hz-cx], [backup][hz-backup] |
| 8 vCPU, 16 GB | netcup VPS 2000 G12.5 | 26.02 | 30.96 | 7.00 | **37.96** | Flat rate, slowed above 2 TB a day | [List][nc], [product][nc-2000] |
| 8 vCPU, 16 GB | Hetzner CPX42 | 59.49 | 70.79 | 14.16 | **84.95** | 20 TB | [Page][hz-cpx], [backup][hz-backup] |
| 8 vCPU, 16 GB | Hetzner CX43, not available that day | 16.49 | 19.62 | 3.93 | **23.55** | 20 TB | [Page][hz-cx], [backup][hz-backup] |
| 8 vCPU, 24 GB | OVHcloud VPS-4 2027 | 23.49 | 27.95 | 5.83 | **33.78** | Unlimited, 3 Gbit/s | [Page][ovh], [catalogue][ovh-api] |

- **Shared CPUs.** Hetzner calls both lines shared, and netcup promises dedicated
  cores only for its root servers. OVHcloud's page does not say. No speed per virtual CPU was
  found on these pages.
- **Backup.** OVHcloud includes one a week; the price is for its daily option. Its
  public page says "from €1.10", the catalogue gives €1.84 without VAT for this size.
  Hetzner charges 20 % of the server price. netcup states its backup price with
  VAT, on a page set to a 24-month contract; its price on a monthly contract was not checked.
- **Region.** OVHcloud's prices are those of its Irish shop, before VAT. netcup's
  are for "no preference Europe"; a fixed country costs €1.86 more for the smaller
  size. Hetzner's are its "from" prices, so a location can cost more.
- **Contract.** netcup's monthly contract is in the table; twelve months cost €14.50
  and €26.92 with VAT. OVHcloud with twelve months paid in advance costs €7.21 and
  €19.96 without VAT.
- OVHcloud has no size with 16 GB. The next one above VPS-2 has 6 virtual CPUs and
  12 GB for €12.24 without VAT.

**The €20 target depends on the provider.** With VAT and a daily backup, the one
that could be ordered below it on that day was OVHcloud's VPS-2. netcup's VPS 1000
misses it by €0.40 with a backup and meets it without. Hetzner's CPX32 misses
it either way.

[ovh]: https://www.ovhcloud.com/en-ie/vps/
[ovh-api]: https://eu.api.ovh.com/v1/order/catalog/public/vps?ovhSubsidiary=IE
[nc]: https://www.netcup.com/en/server/vps
[nc-1000]: https://www.netcup.com/en/server/vps/vps-1000-g12-iv-12m
[nc-2000]: https://www.netcup.com/en/server/vps/vps-2000-g12-iv-12m
[hz-cx]: https://www.hetzner.com/cloud/cost-optimized
[hz-cpx]: https://www.hetzner.com/cloud/regular-performance
[hz-backup]: https://docs.hetzner.com/cloud/servers/backups-snapshots/faq/

## Planning example

Imagine one lobby, four game servers, one survival server and 200 players at
peak. [CL-051](../requirements/cloud.md#cl-051-planning-fixture) invents two
budgets for this network. Neither budget comes from a benchmark. Both include
two CPU units and 4 GiB for shared services and the operating system.

Allow 8 CPU units and 16 GiB per host. Divide each total by the corresponding
capacity, round up and use the larger host count. Assume €30 per host per
month plus €5 for backups across the network.

| Case | CPU units | GiB | Hosts for CPU | Hosts for memory | Hosts | € per month |
|---|---:|---:|---:|---:|---:|---:|
| Six servers at 2 units and 4 GiB each | 14 | 28 | 2 | 2 | 2 | 65 |
| Six servers at 1 unit and 2 GiB each | 8 | 16 | 1 | 1 | 1 | 35 |
| Smaller budget, two game servers stopped | 6 | 12 | 1 | 1 | 1 | 35 |
| Smaller budget, all six running, survival needs 2 GiB more | 8 | 18 | 1 | 2 | 2 | 65 |

The smaller budget saves €30 only if the team can give up a host. Stopping two
games frees capacity but leaves the bill unchanged. At peak, even 2 GiB more
for survival would erase the saving. The single host has no spare capacity in
this example. Check headroom and test the actual maps and player load before
choosing hardware. Multiple hosts here are a pricing exercise. Atoll can
currently run games on [one machine](overview.md#from-one-machine-to-many).
