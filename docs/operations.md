# Operating private Garden staging

## Scope and trust

Use Python 3.12, Git, Bash, systemd and Linux. The control process owns one disposable Parcel repository. Use a dedicated account with a private directory named `garden-<instance>`, mode 0700. Use an account with lingering user services for a deployment that must survive logout. Keep the operator socket on that server. A trusted controller can forward it to a loopback port with SSH and disconnect without affecting jobs.

Anyone who can reach the forwarded port on the client has operator access. Use a single-user client and close the forward when finished. Host, Origin and the custom command header protect browser requests. There is no password login or per-user authorization. Never publish this socket or put an unrestricted HTTP proxy in front of it. Keep the worker endpoint on an ACL-restricted private overlay. Permit only designated worker nodes and the deployment probe.

The operator, control host, Docker broker host and approved independent verifier host are trusted. Workers advertise capabilities without hardware attestation. ZipCI reports in this setup are unsigned. The transport authenticates the verifier and the control plane checks its evidence. A compromised trusted verifier could still lie. Keep the verifier account, KVM permissions and enrollment ceremony separate from builders. A Docker-capable host operator is privileged. Do not mix untrusted tenants on this single-project staging instance.

## Control host

Keep these directories outside the source checkout under the instance root.

| Path | Contents |
| --- | --- |
| `edge/` | `config.json`, TLS certificate `server.pem` and private `server.key` readable only by the service account |
| `state/` | SQLite journal and WAL, bare `parcel.git`, locks, pulse, private socket |
| `receipts/` | Authenticated release reports and installation markers by full Git SHA |
| `releases/<sha>/` | Exact extraction of `git archive` for one reviewed revision |
| `runner/` | Optional co-located build broker, separate from the operator socket and state |

Generate the TLS private key on the server. Issue a certificate with the actual listener IP in the SAN. Give workers only the public trust certificate through a trusted installation channel. Monitor expiry and rotate trust on both ends before switching certificates. The listener accepts loopback and private overlay addresses in 100.64.0.0/10. Example configuration with placeholders follows.

```json
{
  "address": "<private overlay IPv4>",
  "port": 9447,
  "projects": {
    "parcel": {"pool": "compute", "quota": 2, "profile": "<64 lowercase hex characters from ZipCI doctor>"}
  }
}
```

## Workers

Open **Compute → Connect worker** and enter the pairing code from the daemon's private service log. Give the zone a name and compare the displayed capabilities with the intended host. Click a worker's name for details. Drain affected zones before changing protocol versions. Check active slots, upgrade the control plane and affected daemons together and resume only after fresh heartbeats. Changing a runtime image, architecture, tool set or slot count requires a new pairing. Revoke the old identity first.

Each daemon generates its own enrollment secret and independent runtime credential, persisted in a private `data/identity.json`. Credentials never go into the operator UI or the sandbox. The short pairing code expires after ten minutes. Compare the code, tool list, architecture, slots and runtime fingerprint with the intended host before authorizing it. Anyone with operator access could pair a new verifier. Revoke a lost identity, provision fresh keys locally and pair again. Draining accepts renewals until work finishes. Revocation invalidates active assignments. Keep a compatible worker online for every required operation.

### Linux builders

Use `runtime/Dockerfile` on ARM64. For AMD64 run `docker buildx build --platform linux/amd64 --load --iidfile "$runner/native.id" -f runtime/Dockerfile.amd64 runtime` instead of the ARM64 build below. The AMD64 image can be assembled on ARM64. Transfer only the image, confirm its ID and run `codex --version` and `claude --version` on the target architecture. Both recipes pin native OpenAI Codex and Anthropic Claude Code releases. Both share the same image and one serialized build slot. Use the same `releases/<sha>` layout on the builder. Keep the public certificate in `runner/ca.pem` and a Python 3.12 or newer Docker image ID in `runner/daemon.id`.

Run these commands from the checked release on the Linux builder as the service user. The status command also creates the empty profile directories. After pairing, enable sign-in from Garden as described below.

```sh
runner="$(cd ../../runner && pwd)"
docker build --network=none --iidfile "$runner/native.id" -f runtime/Dockerfile runtime
bash ops/agent-login.sh "$runner" both status
```

Use one operator-owned account per provider authorized for this project. Check usage and billing settings before running a goal. Never reuse another project's profile. Exclude `runner/profiles` from backups and use fresh sign-in after restore. The private builder daemon can request model usage through the broker, so trust it with that permission.

Use the full ID from `runner/native.id` for each entry of `runner/providers.json`. Omit a provider from both files if it should never run. Create both profile directories privately before installation, for example by running the status command above. Each profile is local to this builder and can be refreshed by its CLI.

```json
{
  "codex":{"image":"sha256:<native ID>","profile":"<runner>/profiles/codex"},
  "claude":{"image":"sha256:<native ID>","profile":"<runner>/profiles/claude"}
}
```

Use the native ID without its prefix in `runner/worker.json`.

```json
{
  "address":"<private overlay IPv4>", "port":9447,
  "runtime":"<native ID>", "tools":["codex","claude"],
  "data":"/data", "ca":"/ca.pem",
  "brokers":["/sockets/build.sock"], "relay":"/sockets/api.sock"
}
```

Run `bash ops/install-builder.sh`. On a change of runtime ID or tools, first drain the old worker. Once idle, stop the old builder, revoke its identity and move its private identity directory aside on the same host. Install the new builder and pair it through Compute. The daemon has a private identity directory, read-only code, a broker socket and a relay to one TLS destination. It sees the availability of each approved CLI. Only the trusted launcher and broker have Docker access.

On a system without a user service manager, use `bash ops/run-builder.sh` instead. Give the service a dedicated non-root UID and GID with a private `runner` directory. Keep the release root-owned and allow the isolated checkout user to read `garden/` inside its mount. Set `WORKER_UID`, `WORKER_GID` and `DOCKER_GID` for the administrator's launch command. The launcher drops privileges before starting the relay, broker and Docker client. These transient system services restart on exit but require relaunch after reboot. Stop only that instance's `-builder`, `-broker` and `-relay` units after draining before an upgrade.

To run agents and ZipCI in one physical zone, provision separate service accounts, private directories, registrations and credentials. The verifier needs KVM and the trusted builder launcher needs Docker. On the second registration, submit the reviewed `/api/fleet` register command with the existing zone name and an explicit `cohost` set to the other registration's ID. This is an operator-only deployment step. Garden checks architecture, role, project and pool. The zone shows combined slots and its controls affect both registrations. The `verification` field of `/api/compute` reports the verifier's own status. A shared physical host still shares its kernel and administrator. Use a separate machine when independent hardware is required.

- The broker checks local CLI login status periodically and before each model call. An unavailable provider cannot claim new work. This check cannot prove remote entitlement or remaining quota. Inspect `/api/compute` for the registered `tools` and the authenticated `ready` subset. A worker can be online with neither model connected.
- The Git checkout runs in a fresh container with no network or credentials, up to three CPUs, 6 GiB RAM, 256 PIDs, a 180-second timeout and bounded temporary volumes. The host allows a single model response per checkout. A separate model container gets only the relevant profile, request and instructions. It has one CPU, 1 GiB RAM, no checkout and fixed TLS routes to the provider. The CLI profile is trusted and writable for login refresh. Neither the worker daemon nor the model container mounts the control database.
- Codex uses `codex exec` with its native default model. Claude Code uses `claude -p --model opus` with a $0.25 per-turn CLI budget. Both use fresh turns with task tools disabled. The journal supplies conversation and repair context. CLI cost estimates are distinct from subscription billing. Missing costs appear as a dash. There is no local inference fallback.
- To test actual access after sign-in, use an authorized sample goal with each agent. Inspect the provider, logs, proposal and independent evidence. Reject the proposal to preserve the sample branch. Never run this as an implicit CI check.

### Agent sign-ins

Each builder keeps a separate profile per agent. Compare the worker ID, name, tools and image from `/api/compute` with the enrollment you approved. Bind the exact builder ID in the service user's private directory. Use a unique broker key on each host. Run once as the broker account after pairing.

```sh
umask 077
printf '%s\n' "$verified_worker_id" > "$runner/signin.worker"
python3 -B - "$runner" <<'KEY'
import hashlib, secrets, sys
from pathlib import Path
key = secrets.token_hex(32)
with (Path(sys.argv[1]) / "signin.key").open("x") as f:
    f.write(key)
print(hashlib.sha256(key.encode()).hexdigest())
KEY
```

On the control host create `edge/brokers/` with mode 0700. Store just the printed fingerprint in `edge/brokers/<verified_worker_id>` under the private instance root, using a trusted installation channel. Restart the idle broker. It connects outbound on the existing TLS port with the pinned CA. No inbound worker port is needed. A worker enrollment or task credential cannot open this channel. Keep the key and both profiles outside daemon and task mounts. For an older co-located installation without a key or fingerprint, local socket mode remains supported.

Removing the fingerprint cuts off remote sign-ins. Drain first for rotation or re-pairing, then bind a new private key to the approved ID. Removing a binding does not sign out an existing account. Sign out from Garden first if needed.

In **New goal → Choose agent** or **Compute → worker → Agent sign-ins**, click **Sign in**. Keep the tab open. When a CLI has signed in, the server checks its status and waits for a new operator poll before activating the temporary profile. The next worker heartbeat makes the agent selectable. An open draft never starts by itself. A goal submitted through this picker stays with the selected builder, including retries and repairs. It waits during disconnection and fails if that registration is revoked. ZipCI remains independent. API goals without `requested_builder` retain automatic placement and failover.

- **Codex** opens [OpenAI device sign-in](https://learn.chatgpt.com/docs/auth#login-on-headless-devices). Enable device authentication in your account or workspace. Enter only the code from your own just-started CLI on the official OpenAI page. Never share the code.
- **Claude Code** opens [Anthropic's native sign-in flow](https://code.claude.com/docs/en/authentication). If prompted, paste the one-time response in the masked Claude Code prompt or type it and press Enter. It goes to that CLI's standard input. Never paste passwords, keys or session tokens. Follow [Anthropic's hosted CLI terms](https://code.claude.com/docs/en/legal-and-compliance). This is a private single-operator installation.
- Use **Manage sign-ins** to open the worker panel. Finish active turns before signing out. Sign-out prevents new dispatches on that profile while the worker updates its status. A failed operation can require a fresh heartbeat or retry.

Only the trusted browser, operator service and broker handle transient challenges. Keep this path private. Do not log request or response bodies. The POST requires the operator header, checks the worker binding and reaches a private Unix socket outside worker mounts. The login container uses provider-specific TLS routes and has no checkout. Sessions expire after ten minutes or 90 seconds without polling. A broker restart reaps a marked container and removes abandoned staging files. For terminal-only sign-in, run `bash ops/agent-login.sh "$runner" codex` or `claude` interactively on the builder. That terminal helper uses normal outbound networking.

### AMD64 KVM verifier

Use a dedicated host account with access to KVM and an immutable offline ZipCI profile. The tested guest uses one vCPU, 128 MiB memory, Bash and BusyBox with a fixed, read-only root. Check `zipci server doctor --profile "$profile" --json` against the approved profile. Leave at least 15 GiB free before launch. The worker checks the reserve throughout execution. Keep the service account's writable paths limited to private `data` and scratch directories.

Place `worker.json` and `ca.pem` in the verifier instance root. Use protected absolute paths under a root-owned directory outside home directories. The account needs read access to code, profile and config. It must own its private data and scratch.

```json
{
  "address":"<private overlay IPv4>", "port":9447,
  "runtime":"<profile ID>", "tools":["zipci"],
  "data":"<instance>/data", "ca":"<instance>/ca.pem",
  "zipci":{"binary":"<zipci path>","profile":"<profile.toml path>",
           "profile_id":"<profile ID>","scratch":"<scratch path>","min_free_bytes":16106127360}
}
```

From the checked verifier release, set `SERVICE_NAME=garden-<instance>-verify`, `WORKER_UID`, `WORKER_GID`, `KVM_GID` and `SCRATCH` and run `bash ops/run-verifier.sh` as the host administrator. It drops privileges before starting Python. This transient service restarts on process exit but needs relaunch after a host reboot. Drain before upgrading, wait for the slot to empty, stop just this unit and launch the new release. No worker requires inbound SSH to take work.

## ZipCI release procedure

Use a reviewed clean commit. Keep installation credentials off the verifier. Run these steps from a trusted release controller or CI job, gating each step on successful completion.

1. Resolve the intended ref to a full SHA. Verify the review, branch policy and actual GitHub ref. Prepare a Git bundle of the exact reviewed ref with `git bundle create - HEAD` from that commit. Use only a repository with history safe to share with the verifier.
2. On the dedicated KVM verifier set `ZIPCI_BIN`, `ZIPCI_PROFILE`, `ZIPCI_SCRATCH` and `ZIPCI_FLOOR=16106127360`. Pipe the bundle to the reviewed `bash ops/zipci-release.sh "$sha"` as the restricted non-root account. It runs the Garden pipeline without caching, checks shell syntax and generates a full path, mode and SHA-256 manifest. Preserve its JSON stdout over authenticated transport as `receipts/<sha>.json` on the release host. A failing command, missing output or failed guest blocks installation.
3. Extract the exact SHA into a new release directory on the control host. Run `python3 -B -m garden.release` there. Run `GARDEN_TEST_IMAGE="$(cat ../../runner/native.id)" python3 -B -m unittest discover -s tests` on the Linux ARM64 build host. Check each JavaScript file with `node --check` and run `node --test tests/*.test.js`. The optional test uses real Docker and a fixture in place of the model response. Omitting that variable skips this test. Python and Node checks run outside the small Bash guest.
4. After merge, repeat verification for the actual integration SHA if it changed. Run `bash ops/install-stage.sh` from that immutable release. It verifies the receipt, serializes installation, starts the scheduler and web service, probes TLS and compares both live revisions. Repeating a healthy installation is a no-op. A previously installed, superseded revision is refused. Deploy a reviewed revert as a new release if rollback is required.
5. Update drained workers, resume them, check `/api/compute` and run an isolated smoke goal. Run `python3 -B -m garden.adapters OWNER/REPO main "$sha" /absolute/path/to/state/garden.sock` against the public repository. A healthy control process alone does not establish worker readiness.

## Operations and production prerequisites

The console polls `/api/changes?since=<sequence>` every 1.5 seconds and reads up to 512 journal rows per page. The overview keeps transitions only. Selecting a goal requests its own full stream with `&goal=<id>`. Advancing by the returned cursor also skips filtered rows. Compute refreshes approximately every five seconds. Reload the tab after application upgrades to pick up changed assets.

- Inspect the user journal for the instance's `-web`, `-supervisor`, `-broker`, `-builder` and `-relay` services. The verifier has its own system journal. Check the pulse age, last worker heartbeat, queue age, lease expirations, repair counts, disk headroom and the last confirmed Git ref. Alert on a missing pulse for ten seconds, a missing worker heartbeat for 30 seconds, stalled checks or exhausted retry budgets. Restrict event and log access. Redaction is best effort.
- For a consistent backup, drain and stop writers including the web service. Capture SQLite with its backup API and the matching bare repository with all candidate refs. Save release receipts and configuration separately. Encrypt off-host, restrict access and store keys separately. Never archive model credentials, worker identity files or private keys in source control. Restart services and resume after checking both revisions.
- Restore to an isolated directory before opening ingress. Check SQLite integrity, run `git fsck --strict`, compare the refs with journaled landings and test replay. Restore the matching state pair on failure. Never seed a fresh journal under an existing target. If either side is missing, keep writes stopped and investigate.
- The current service serializes writes and reconstructs state from events. The Goals API bounds responses to 100 goals and supports page, query, zone and state filters. A test exercises 1,000 queued tasks. Concurrent throughput is limited by slots and quota. For larger installations use indexed projections, per-goal event subscriptions, durable object storage, a transactional scheduler with leader fencing and tenant-scoped service identities.
- Before a production deployment require authenticated operator sessions with access controls, restricted worker ingress, managed key rotation, independent verifier provenance, backups with a tested recovery objective and a deployment adapter with idempotent release IDs, observed revision checks and rollback ownership. Provisioning new cloud instances is outside the bring-your-own worker implementation.
