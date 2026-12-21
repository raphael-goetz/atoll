# Upgrades and backups

An all-in-one host keeps all of its state in one data directory:
`~/.atoll/control` by default and `/var/lib/atoll/control` for the
[systemd unit](installation.md#install-as-a-systemd-service). It holds the
store, the audit log, keys, the node root and the lobby. Keep it private and
back it up as a whole.

## Back up and restore

Atoll is pre-alpha. Back up only while Atoll is stopped, so the embedded
store and the game worlds are consistent.

```sh
atoll status                # must report that Atoll is not running
tar -czf atoll-backup.tar.gz -C ~/.atoll control
```

To restore, stop Atoll, move the current data directory aside, extract the
backup in its place and start Atoll again with the version that wrote the
backup.

## Upgrade

1. Download and verify the new archive as in the [quickstart](quickstart.md).
2. Stop Atoll with Ctrl-C or `sudo systemctl stop atoll`. It drains the lobby
   first.
3. Back up the data directory.
4. Replace the executable. Under systemd, copy the new `atoll`,
   `atoll-proxy` and `systemd/*.service` files as in the
   [installation guide](installation.md#install-as-a-systemd-service), keep
   `/etc/atoll` and run `systemctl daemon-reload`.
5. Start Atoll. `atoll --version` prints the version, source revision and
   build target.

To roll back, stop Atoll, restore the backup taken in step 3 and start the
previous executable.

## Coming with operations hardening

Online backups with consistent snapshots and retention, encrypted secrets,
versioned store migrations and an upgrade check that refuses unsafe jumps
are roadmap [step 97](../ROADMAP.md). Their requirements are listed under
[recovery, secrets and operator visibility](../requirements/cloud.md#recovery-secrets-and-operator-visibility).
This page will link to that guide when it lands.
