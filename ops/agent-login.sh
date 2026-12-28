#!/bin/bash
# Run from an interactive terminal on the builder. No source or worker mounts.
set -euo pipefail
umask 077
root=${1:?Supply the absolute runner directory}
agent=${2:-both}
mode=${3:-login}
[[ $root =~ ^/[A-Za-z0-9._/-]+$ && -d $root && $EUID -ne 0 ]]
image=$(cat "$root/native.id")
[[ $image =~ ^sha256:[0-9a-f]{64}$ ]]
case $agent in
    both) agents=(codex claude) ;;
    codex|claude) agents=("$agent") ;;
    *) exit 2 ;;
esac
[[ $mode == status || ( $mode == login && -t 0 && -t 1 ) ]]
mkdir -p "$root/profiles"
for provider in "${agents[@]}"; do
    profile="$root/profiles/$provider"
    mkdir -p "$profile"
    [[ ! -L "$profile" && $(stat -c '%u:%a' "$profile") == "$EUID:700" ]]
    exec 9>"$profile.lock"
    flock -w 200 9
    common=(--rm --init --pull=never --read-only --cap-drop=ALL --security-opt=no-new-privileges
            --memory=768m --memory-swap=768m --cpus=1 --cpu-shares=64 --pids-limit=128
            --log-driver=none --user="$EUID:$(id -g)" --tmpfs=/tmp:rw,size=64m,mode=1777
            -e HOME=/tmp -w /tmp --mount "type=bind,src=$profile,dst=/profile")
    if [[ $provider == codex ]]; then
        common+=(-e CODEX_HOME=/profile)
        login=(codex login --device-auth)
        status=(codex login status)
    else
        common+=(-e CLAUDE_CONFIG_DIR=/profile)
        login=(claude auth login --claudeai)
        status=(claude auth status)
    fi
    if [[ $mode == login ]]; then
        echo "Garden · $provider"
        docker run -it "${common[@]}" "$image" "${login[@]}"
    fi
    if docker run --network=none "${common[@]}" "$image" "${status[@]}" >/dev/null 2>&1; then
        echo "$provider signed in"
    else
        echo "$provider sign-in unavailable"
    fi
    exec 9>&-
done
