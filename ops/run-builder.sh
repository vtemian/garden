#!/bin/bash
# Transient system services on a host without a per-user systemd manager.
set -euo pipefail
umask 077
revision=${PWD##*/}
root=$(dirname "$(dirname "$PWD")")
name=${root##*/}
: "${WORKER_UID:?}" "${WORKER_GID:?}" "${DOCKER_GID:?}"
[[ $EUID -eq 0 && $revision =~ ^[0-9a-f]{40}$ && $name =~ ^garden-[a-z0-9-]+$ ]]
[[ $root =~ ^/[A-Za-z0-9./_-]+$ && $PWD == "$root/releases/$revision" ]]
for id in "$WORKER_UID" "$WORKER_GID" "$DOCKER_GID"; do
    [[ $id =~ ^[1-9][0-9]*$ ]]
done
[[ $WORKER_GID != "$DOCKER_GID" && $(stat -c %g /var/run/docker.sock) == "$DOCKER_GID" ]]
[[ $(stat -c %u "$root/runner") == "$WORKER_UID" && ! -e $root/runner/active ]]
[[ $(df -B1 --output=avail "$root" | tail -1) -gt 16106127360 ]]
private=(/usr/bin/setpriv --reuid="$WORKER_UID" --regid="$WORKER_GID" --no-new-privs)
"${private[@]}" --groups="$DOCKER_GID" /bin/bash ops/install-builder.sh check
for role in relay broker builder; do
    if systemctl is-active --quiet "$name-$role"; then
        echo "Drain the worker and stop its units before upgrading." >&2
        exit 1
    fi
done
for role in relay broker builder; do
    groups="--groups=$DOCKER_GID"
    if [[ $role == relay ]]; then groups=--clear-groups; fi
    systemd-run --collect --unit "$name-$role" --working-directory="$PWD" \
        -p NoNewPrivileges=yes -p ProtectHome=yes -p UMask=0077 -p MemoryMax=256M \
        -p CPUQuota=50% -p Nice=15 -p TasksMax=96 -p Restart=always -p RestartSec=5 \
        --setenv=HOME="$root/runner" "${private[@]}" "$groups" /bin/bash ops/install-builder.sh "$role"
done
