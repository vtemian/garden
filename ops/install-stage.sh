#!/bin/bash
# Run from an immutable, archived release in ROOT/releases/SHA.
set -euo pipefail
umask 077
revision=${PWD##*/}
root=$(dirname "$(dirname "$PWD")")
name=${root##*/}
[[ $revision =~ ^[0-9a-f]{40}$ && $name =~ ^garden-[a-z0-9-]+$ && $PWD == "$root/releases/$revision" ]]
[[ $root =~ ^/[A-Za-z0-9./_-]+$ && -f $root/edge/config.json && -f garden/static/index.html ]]
bin=$root/bin/$revision
[[ -f $bin/garden && -x $bin/garden && ! -L $bin/garden ]]
[[ $("$bin/garden" revision) == "$revision" && $(cat "$bin/dist/revision") == "$revision" ]]
for module in console/*.ts; do
    asset=${module##*/}
    [[ -s $bin/dist/${asset%.ts}.js && ! -L $bin/dist/${asset%.ts}.js ]]
done
"$bin/garden" release
openssl verify -purpose sslserver -verify_ip "$(jq -er .address "$root/edge/config.json")" \
    -CAfile "$root/edge/server.pem" "$root/edge/listener.pem"
[[ -r $root/edge/listener.key ]]
mkdir -p "$root/state"
exec 9>"$root/state/release.lock"
flock -w 60 9
receipt="$root/receipts/$revision.installed"
ready() {
    "$bin/garden" ready "$root/state/garden.sock" "$revision" 2>/dev/null
}
if ready; then
    touch "$receipt"
    echo "Already serving $revision"
    exit 0
fi
if [[ -f $receipt ]]; then
    echo "Refusing to replay a superseded or unhealthy release. Inspect both running units." >&2
    exit 1
fi
units="$HOME/.config/systemd/user"
mkdir -p "$units"
for component in supervisor web; do
    entry=$component
    if [[ $component == supervisor ]]; then entry=control; fi
    target="$units/$name-$component.service"
    if [[ -e "$target" || -L "$target" ]]; then
        grep -Fxq "Environment=GARDEN_HOME=$root/state" "$target" || exit 1
    fi
    cat > "$target.tmp" <<UNIT
[Unit]
Description=Garden staging $component

[Service]
WorkingDirectory=$PWD
Environment=GARDEN_HOME=$root/state
Environment=GARDEN_REVISION=$revision
Environment=GARDEN_DIST=$bin/dist
ExecStart=$bin/garden $entry
UMask=0077
Restart=always
RestartSec=2
NoNewPrivileges=yes
MemoryMax=512M
CPUQuota=100%
TasksMax=96

[Install]
WantedBy=default.target
UNIT
    mv "$target.tmp" "$target"
done
systemctl --user daemon-reload
for component in supervisor web; do
    systemctl --user enable "$name-$component.service"
    systemctl --user restart "$name-$component.service"
done
for _ in {1..20}; do
    if ready; then
        touch "$receipt"
        echo "Serving $revision on $root/state/garden.sock"
        exit 0
    fi
    sleep 1
done
echo "Check journalctl --user -u $name-web -u $name-supervisor" >&2
exit 1
