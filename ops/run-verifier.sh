#!/bin/bash
# Launch a dedicated, unprivileged KVM worker from a root-owned immutable release.
set -euo pipefail
umask 077
revision=${PWD##*/}
root=$(dirname "$(dirname "$PWD")")
: "${SERVICE_NAME:?}" "${WORKER_UID:?}" "${WORKER_GID:?}" "${KVM_GID:?}" "${SCRATCH:?}"
[[ $EUID -eq 0 && $revision =~ ^[0-9a-f]{40}$ && $SERVICE_NAME =~ ^garden-[a-z0-9-]+-verify$ ]]
[[ $root =~ ^/[A-Za-z0-9./_-]+$ && $SCRATCH =~ ^/[A-Za-z0-9./_-]+$ ]]
for id in "$WORKER_UID" "$WORKER_GID" "$KVM_GID"; do
    [[ $id =~ ^[1-9][0-9]*$ ]]
done
garden=$root/bin/$revision/garden
[[ $PWD == "$root/releases/$revision" && -c /dev/kvm && -f $root/worker.json ]]
[[ -f $garden && -x $garden && ! -L $garden ]]
[[ $(stat -c %u "$SCRATCH") == "$WORKER_UID" && $(stat -c %u "$root/data") == "$WORKER_UID" ]]
[[ $(df -B1 --output=avail "$SCRATCH" | tail -1) -gt 16106127360 ]]
private=(/usr/bin/setpriv --reuid="$WORKER_UID" --regid="$WORKER_GID" --groups="$KVM_GID" --no-new-privs)
[[ $("${private[@]}" "$garden" revision) == "$revision" ]]
"${private[@]}" "$garden" check-verifier "$root" "$SCRATCH"
systemd-run --collect --unit "$SERVICE_NAME" -p NoNewPrivileges=yes -p ProtectSystem=strict \
    -p ProtectHome=yes -p PrivateTmp=yes -p "ReadWritePaths=$root/data" -p "ReadWritePaths=$SCRATCH" \
    -p UMask=0077 -p MemoryMax=512M -p TasksMax=64 -p CPUQuota=100% -p Nice=15 \
    -p DevicePolicy=closed -p 'DeviceAllow=/dev/kvm rw' -p Restart=always -p RestartSec=5 \
    --setenv="GARDEN_WORKER=$root/worker.json" --working-directory="$PWD" \
    "${private[@]}" "$garden" worker
