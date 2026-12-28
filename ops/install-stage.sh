#!/bin/bash
# Run from an immutable, archived release in ROOT/releases/SHA.
set -euo pipefail
umask 077
revision=${PWD##*/}
root=$(dirname "$(dirname "$PWD")")
name=${root##*/}
[[ $revision =~ ^[0-9a-f]{40}$ && $name =~ ^garden-[a-z0-9-]+$ && $PWD == "$root/releases/$revision" ]]
[[ $root =~ ^/[A-Za-z0-9./_-]+$ && -f $root/state/providers.json && -f garden/web.py ]]
units="$HOME/.config/systemd/user"
mkdir -p "$units"
for component in supervisor web; do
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
ExecStart=/usr/bin/python3 -B -m garden.$component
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
    if curl --silent --fail --unix-socket "$root/state/garden.sock" http://localhost/api/state |
        python3 -c 'import json,sys
data=json.load(sys.stdin)
sys.exit(0 if data["online"] and data["revision"] == data["worker"]["revision"] == sys.argv[1] else 1)' "$revision" 2>/dev/null
    then
        echo "Serving $revision on $root/state/garden.sock"
        exit 0
    fi
    sleep 1
done
echo "Check journalctl --user -u $name-web -u $name-supervisor" >&2
exit 1
