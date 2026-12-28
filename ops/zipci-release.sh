#!/bin/bash
# Run as the restricted KVM verifier with a trusted Git bundle on stdin.
set -euo pipefail
umask 077
sha=$1
[[ $sha =~ ^[0-9a-f]{40}$ && $EUID -ne 0 ]]
: "${ZIPCI_BIN:?}" "${ZIPCI_PROFILE:?}" "${ZIPCI_SCRATCH:?}" "${ZIPCI_FLOOR:?}"
check_space() {
    local free
    free=$(df --output=avail -B1 "$ZIPCI_SCRATCH" | tail -1)
    ((free > ZIPCI_FLOOR && ZIPCI_FLOOR >= 15 * 1024**3))
}
check_space
work=$(mktemp -d "$ZIPCI_SCRATCH/ci.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
cd "$work"
export HOME=$work TMPDIR=$work GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null ZIPCI_BENCHMARK_METRICS=1
ulimit -f 8192
cat > input.bundle
git init --bare -q repo
git -C repo bundle unbundle ../input.bundle > heads
grep -q "^$sha " heads
git -C repo cat-file blob "$sha:zipci.toml" > pipeline.toml
check_space
"$ZIPCI_BIN" server doctor --profile "$ZIPCI_PROFILE" --json > doctor
python3 -B -c 'import json,sys; sys.exit(0 if json.load(open("doctor"))["ok"] is True else 1)'
timeout -k 2 45 "$ZIPCI_BIN" client run --repo repo --rev "$sha" --pipeline pipeline.toml --json \
    --jobs 1 --profile "$ZIPCI_PROFILE" --state state --artifacts artifacts > report
check_space
python3 -B -c 'import json, pathlib
print(json.dumps(dict(profile=json.load(open("doctor"))["profile"], report=json.load(open("report")),
                      proof=pathlib.Path("artifacts/garden/proof").read_text())))'
