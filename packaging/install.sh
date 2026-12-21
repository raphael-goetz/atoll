#!/bin/sh
# Install Atoll from an extracted release archive on a Linux host with systemd.
#
# Read this file before running it. It only copies files from this directory,
# creates the unprivileged `atoll` account and reloads systemd. It downloads
# nothing, never overwrites existing configuration and does not enable or start
# any unit. Run `sh install.sh --dry-run` to print the actions without making
# changes.
#
# Usage: sudo sh install.sh [--dry-run] [--prefix DIR]
set -eu

prefix=/usr/local
dry_run=0
while [ "$#" -gt 0 ]; do
    case "$1" in
        --dry-run) dry_run=1 ;;
        --prefix) shift; prefix=${1:?--prefix needs a directory} ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

here=$(cd "$(dirname "$0")" && pwd)
units=/etc/systemd/system
config=/etc/atoll

run() {
    echo "+ $*"
    if [ "$dry_run" -eq 0 ]; then
        "$@"
    fi
}

# Copy a template only when the destination does not exist yet.
keep() {
    if [ -e "$3" ]; then
        echo "= keeping existing $3"
    else
        run install -m "$1" "$2" "$3"
    fi
}

for file in atoll atoll-proxy systemd/atoll.service systemd/atoll.sysusers; do
    [ -f "$here/$file" ] || { echo "missing $here/$file: run this script from the extracted archive" >&2; exit 1; }
done
if [ "$prefix" != /usr/local ]; then
    echo "the bundled units start /usr/local/bin/atoll; edit them after installing to $prefix" >&2
fi
if [ "$dry_run" -eq 0 ] && [ "$(id -u)" -ne 0 ]; then
    echo "run as root, or add --dry-run" >&2
    exit 1
fi
[ -d /run/systemd/system ] || echo "systemd is not running; installing files only" >&2

run install -d -m 0755 "$prefix/bin" "$prefix/share/doc/atoll" "$units"
run install -m 0755 "$here/atoll" "$here/atoll-proxy" "$prefix/bin/"
run cp -R "$here/README.md" "$here/COPYING" "$here/SOURCE.md" "$here/manifest.json" "$here/licenses" "$prefix/share/doc/atoll/"
run install -d -m 0755 /etc/sysusers.d
keep 0644 "$here/systemd/atoll.sysusers" /etc/sysusers.d/atoll.conf
if command -v systemd-sysusers >/dev/null 2>&1; then
    run systemd-sysusers /etc/sysusers.d/atoll.conf
else
    echo "systemd-sysusers not found: create a system user named atoll with home /var/lib/atoll" >&2
fi
# The units also create their state directories. This one lets the owner
# bootstrap run before the first start.
run install -d -m 0700 -o atoll -g atoll /var/lib/atoll
for unit in atoll.service atoll-control.service atoll-node.service atoll-proxy.service; do
    run install -m 0644 "$here/systemd/$unit" "$units/$unit"
done
run install -d -m 0755 "$config"
keep 0600 "$here/systemd/atoll.env" "$config/atoll.env"
keep 0600 "$here/systemd/control.env" "$config/control.env"
keep 0600 "$here/systemd/node.env" "$config/node.env"
keep 0644 "$here/examples/proxy.toml" "$config/proxy.toml"
if [ -d /run/systemd/system ]; then
    run systemctl daemon-reload
fi

cat <<'NEXT'

Installed. Nothing is running yet. For the all-in-one host:

  sudo -u atoll atoll auth bootstrap --data-dir /var/lib/atoll/control
  sudo systemctl enable --now atoll.service
  journalctl -u atoll.service -f

Edit /etc/atoll/atoll.env to accept players from other machines.
See README.md for the split control, node and proxy units.
NEXT
