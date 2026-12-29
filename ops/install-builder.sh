#!/bin/bash
# Single-slot hosted builder. Run from a checked release on a Linux Docker host.
set -euo pipefail
umask 077
revision=${PWD##*/}
root=$(dirname "$(dirname "$PWD")")
name=${root##*/}
[[ $revision =~ ^[0-9a-f]{40}$ && $name =~ ^garden-[a-z0-9-]+$ && $PWD == "$root/releases/$revision" ]]
[[ $root =~ ^/[A-Za-z0-9./_-]+$ && $EUID -ne 0 ]]
runner=$root/runner
garden=$root/bin/$revision/garden
[[ -f $garden && -x $garden && ! -L $garden ]]
[[ $("$garden" revision) == "$revision" ]]
native=$(cat "$runner/native.id")
[[ $native =~ ^sha256:[0-9a-f]{64}$ ]]
mkdir -p "$runner/broker" "$runner/data"
endpoint=$("$garden" check-builder "$runner")
[[ $endpoint =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}:[0-9]{1,5}$ ]]
if [[ ${1:-} == relay ]]; then
    exec systemd-socket-activate -l "$runner/broker/api.sock" /usr/lib/systemd/systemd-socket-proxyd "$endpoint"
fi
docker image inspect "$native" >/dev/null
builder=(/usr/bin/docker run --rm --name "$name-builder" --pull=never --init --read-only --network=none
    --user="$(id -u):$(id -g)" --cap-drop=ALL --security-opt=no-new-privileges
    --memory=128m --memory-swap=128m --pids-limit=32 --cpus=0.5 --log-driver=none
    --mount "type=bind,src=$garden,dst=/garden,readonly" -v "$runner/data:/data:rw" -v "$runner/broker:/sockets:ro"
    -v "$runner/ca.pem:/ca.pem:ro" -v "$runner/worker.json:/worker.json:ro"
    -e GARDEN_WORKER=/worker.json --entrypoint=/garden "$native" worker)
case ${1:-install} in
    check) exit 0 ;;
    broker) export GARDEN_RUNNER="$runner"; exec "$garden" broker ;;
    builder) exec "${builder[@]}" ;;
    install) ;;
    *) exit 2 ;;
esac
units="$HOME/.config/systemd/user"
mkdir -p "$units"
for unit in relay.socket relay.service broker.service builder.service; do
    target="$units/$name-$unit"
    if [[ -e "$target" || -L "$target" ]]; then
        grep -Fxq "# Garden $runner" "$target" || exit 1
    fi
    printf '# Garden %s\n[Unit]\nDescription=Garden %s\n' "$runner" "$unit" > "$target.tmp"
done
cat >> "$units/$name-relay.socket.tmp" <<UNIT
[Socket]
ListenStream=$runner/broker/api.sock
SocketMode=0600
RemoveOnStop=yes
[Install]
WantedBy=sockets.target
UNIT
cat >> "$units/$name-relay.service.tmp" <<UNIT
[Service]
ExecStart=/usr/lib/systemd/systemd-socket-proxyd $endpoint
NoNewPrivileges=yes
MemoryMax=32M
UNIT
cat >> "$units/$name-broker.service.tmp" <<UNIT
[Service]
WorkingDirectory=$PWD
Environment=GARDEN_RUNNER=$runner
ExecStart=$garden broker
NoNewPrivileges=yes
UMask=0077
Restart=always
RestartSec=3
MemoryMax=192M
TasksMax=64
[Install]
WantedBy=default.target
UNIT
cat >> "$units/$name-builder.service.tmp" <<UNIT
After=$name-relay.socket $name-broker.service
Requires=$name-relay.socket
Wants=$name-broker.service
[Service]
ExecStart=${builder[*]}
ExecStop=/usr/bin/docker stop -t 4 $name-builder
Restart=always
RestartSec=3
NoNewPrivileges=yes
[Install]
WantedBy=default.target
UNIT
for unit in relay.socket relay.service broker.service builder.service; do
    mv "$units/$name-$unit.tmp" "$units/$name-$unit"
done
systemctl --user daemon-reload
systemctl --user enable "$name-relay.socket" "$name-broker.service" "$name-builder.service"
systemctl --user stop "$name-builder.service" "$name-relay.service"
systemctl --user restart "$name-relay.socket" "$name-broker.service" "$name-builder.service"
