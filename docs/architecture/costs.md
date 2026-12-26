# Cost report

This page keeps three things apart: what was measured, what has to be rented and
what a model says. It answers [CL-050](../requirements/cloud.md#cl-050-single-host-fixture)
and [CL-051](../requirements/cloud.md#cl-051-planning-fixture) as far as the
measurements go.

## What has to be rented

A provider rents fixed sizes. A network that uses 3 GiB still pays for the server
it runs on. The target in [the vision](../vision.md) is one server with at most
4 virtual CPUs and 8 GiB for €20 a month or less, with everything the
network needs.

List prices in euros per month, read on 26 December 2026. The bold column is what
a private customer in Germany pays without a long contract: 19 % VAT and a daily
backup included.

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

## What a model says: 35 game processes

**This is a model, not a measurement.** It takes the inputs of
[CL-051](../requirements/cloud.md#cl-051-planning-fixture): reservations of a
previous network on one side, assumed budgets for Atoll on the other. Neither
invoices nor measured use of that network were found.

`hosts = max(3, ceil(CPU units / 24), ceil(GiB / 150))`, and
`monthly cost = hosts × €371.13 + €6.66`. Both prices are assumptions of the
fixture, not list prices of a provider.

| Case | CPU units | GiB | Hosts for CPU | Hosts for memory | Hosts | € per month |
|---|---:|---:|---:|---:|---:|---:|
| Previous network, as reserved | 159.75 | 698.75 | 7 | 5 | 7 | 2,604.57 |
| Atoll, budget of 1 unit and 3 GiB per game process | 48 | 133 | 2 | 1 | 3 | 1,120.05 |
| Atoll, twice that budget | 83 | 238 | 4 | 2 | 4 | 1,491.18 |
| Atoll, with separate data services (60 units, 216 GiB) | 108 | 349 | 5 | 3 | 5 | 1,862.31 |
| Atoll, budget of 1 unit and **measured memory** per game process | 48 | 39.4 | 2 | 1 | 3 | 1,120.05 |

The first four rows confirm the numbers of the fixture. The last row replaces the
assumed 3 GiB per game process by 333 MiB. That is the most that any single server used
with 100 bots in the [distro runs](benchmarks.md#server-distros): the arena, in its
worst round. 35 of them need 11.4 GiB instead of 105. The CPU budget, the entry hosts
(12 GiB) and the shared services (16 GiB) stay assumptions, so this row is a model too.
Real maps, own games and longer runs will probably need more than 333 MiB.

**The measured memory does not lower the bill.** It frees 94 GiB, but the model never
rents fewer than three hosts.

Two more things limit what the model shows:

- **CPU decides, not memory.** The previous network needs seven hosts for its CPU
  reservations and five for its memory. Atoll's budget of one unit per process
  is an assumption, and it carries most of the 57 % difference.
- **Three hosts are the floor.** By CPU and memory alone, Atoll's first case would
  fit on two.
