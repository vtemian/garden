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
image=$(cat "$runner/daemon.id")
[[ $image =~ ^sha256:[0-9a-f]{64}$ ]]
native=$(cat "$runner/native.id")
[[ $native =~ ^sha256:[0-9a-f]{64}$ ]]
mkdir -p "$runner/broker" "$runner/data"
endpoint=$(python3 -B - "$runner" <<'PY'
import ipaddress,json,sys
from pathlib import Path
from garden.model import profile_path
root = Path(sys.argv[1])
cfg = json.loads((root / "worker.json").read_text())
providers = json.loads((root / "providers.json").read_text())
native = (root / "native.id").read_text().strip()
def expected_profile(key, spec):
    profile = root / "profiles" / key
    if spec["profile"] != str(profile):
        return False
    if not profile.exists() and not profile.is_symlink():
        # A crash can land between the two promotion renames. Only the broker
        # holding its instance lock may actually recover the old account.
        old = profile.with_name(".signin-" + key) / "old"
        return old.is_dir() and old.resolve() == old
    return profile_path(key, spec) == profile

if (sorted(cfg["tools"]) != sorted(providers) or not providers.keys() <= {"codex", "claude"}
        or not providers or "sha256:" + cfg["runtime"] != native
        or any(spec["image"] != native or not expected_profile(key, spec)
               for key, spec in providers.items())
        or cfg["brokers"] != ["/sockets/build.sock"] or cfg["relay"] != "/sockets/api.sock"
        or type(cfg["port"]) is not int or not (root / "ca.pem").is_file()):
    raise SystemExit("Check broker scope, image and connection settings")
print(str(ipaddress.IPv4Address(cfg["address"])) + ":" + str(cfg["port"]))
PY
)
if [[ ${1:-} == relay ]]; then
    exec systemd-socket-activate -l "$runner/broker/api.sock" /usr/lib/systemd/systemd-socket-proxyd "$endpoint"
fi
docker image inspect "$image" "$native" >/dev/null
builder=(/usr/bin/docker run --rm --name "$name-builder" --pull=never --init --read-only --network=none
    --user="$(id -u):$(id -g)" --cap-drop=ALL --security-opt=no-new-privileges
    --memory=128m --memory-swap=128m --pids-limit=32 --cpus=0.5 --log-driver=none
    -v "$PWD/garden:/app/garden:ro" -v "$runner/data:/data:rw" -v "$runner/broker:/sockets:ro"
    -v "$runner/ca.pem:/ca.pem:ro" -v "$runner/worker.json:/worker.json:ro"
    -w /app -e GARDEN_WORKER=/worker.json "$image" python3 -B -m garden.worker)
case ${1:-install} in
    check) exit 0 ;;
    broker) export GARDEN_RUNNER="$runner"; exec /usr/bin/python3 -B -m garden.broker ;;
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
ExecStart=/usr/bin/python3 -B -m garden.broker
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
