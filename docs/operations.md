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

Open **Compute → Connect worker** and enter the pairing code from the daemon's private service log. Give the zone a name and compare the displayed capabilities with the intended host. Click a worker's name for details. Drain both workers before changing protocol versions. Check active slots, upgrade the control plane and both daemons together and resume only after both send fresh heartbeats. Changing a runtime image, architecture, tool set or slot count requires a new pairing. Revoke the old identity first.

Each daemon generates its own enrollment secret and independent runtime credential, persisted in a private `data/identity.json`. Credentials never go into the operator UI or the sandbox. The short pairing code expires after ten minutes. Compare the code, tool list, architecture, slots and runtime fingerprint with the intended host before authorizing it. Anyone with operator access could pair a new verifier. Revoke a lost identity, provision fresh keys locally and pair again. Draining accepts renewals until work finishes. Revocation invalidates active assignments. Keep a compatible worker online for every required operation.

### ARM64 builder

Build `runtime/Dockerfile` natively on the Linux build host. Run `sh runtime/fetch-model.sh` from the directory in which the pinned model should reside, using the absolute script path. Both inputs are checksum-pinned. The Codex CLI uses a local CPU-only Qwen3 model with networking disabled. API cost is zero for this configuration. Compute time still consumes host resources.

Use an immutable release on the builder, in the same `releases/<sha>` layout. Save a local Python 3.12 image ID including `sha256:` in `runner/daemon.id` and the public certificate in `runner/ca.pem`. Install one provider per restricted broker. Example `runner/providers.json` follows.

```json
{"codex":{"image":"sha256:<agent image ID>","model":"<absolute model path>","description":"Offline Codex CLI"}}
```

Use the agent image ID without its prefix in `runner/worker.json`.

```json
{
  "address":"<private overlay IPv4>", "port":9447,
  "runtime":"<agent image ID>", "tools":["codex"],
  "data":"/data", "ca":"/ca.pem",
  "brokers":["/sockets/build.sock"], "relay":"/sockets/api.sock"
}
```

Run `bash ops/install-builder.sh` in the checked release. The service runs one slot. Only the trusted broker can ask Docker to run the pinned image. The low-priority sandbox has three CPUs maximum, 6 GiB RAM, 256 PIDs, a 180-second inner timeout, read-only root and bounded temporary volumes. The worker daemon has a private identity directory, read-only code, a broker socket and a relay to one TLS destination. It has no network interface to other hosts. Use separate brokers, sockets and resource budgets to configure additional slots.

To enable Claude Code, provision a separate pinned image and broker with provider `claude`, `image`, `description`, `agent_env` and `egress_network`. Supply only an authorized server-side model credential. Allow outbound access only to the required provider through an administrator-controlled network policy. Never inject infrastructure credentials, local login sessions or other project secrets. The Claude adapter limits a turn to $0.25. It stays offline until configured and paired.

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
3. Extract the exact SHA into a new release directory on the control host. Run `python3 -B -m garden.release` there. Run `GARDEN_TEST_PROVIDERS=/absolute/path/to/offline/providers.json python3 -B -m unittest discover -s tests` on the Linux ARM64 build host. Check each JavaScript file with `node --check` and run `node --test tests/*.test.js`. The optional test uses real Docker and the offline model. Omitting that variable skips this test. Python and Node checks run outside the small Bash guest.
4. After merge, repeat verification for the actual integration SHA if it changed. Run `bash ops/install-stage.sh` from that immutable release. It verifies the receipt, serializes installation, starts the scheduler and web service, probes TLS and compares both live revisions. Repeating a healthy installation is a no-op. A previously installed, superseded revision is refused. Deploy a reviewed revert as a new release if rollback is required.
5. Update drained workers, resume them, check `/api/compute` and run an isolated smoke goal. Run `python3 -B -m garden.adapters OWNER/REPO main "$sha" /absolute/path/to/state/garden.sock` against the public repository. A healthy control process alone does not establish worker readiness.

## Operations and production prerequisites

The console polls `/api/changes?since=<sequence>` every 1.5 seconds and reads up to 512 journal rows per page. The overview keeps transitions only. Selecting a goal requests its own full stream with `&goal=<id>`. Advancing by the returned cursor also skips filtered rows. Compute refreshes approximately every five seconds. Reload the tab after application upgrades to pick up changed assets.

- Inspect the user journal for the instance's `-web`, `-supervisor`, `-broker`, `-builder` and `-relay` services. The verifier has its own system journal. Check the pulse age, last worker heartbeat, queue age, lease expirations, repair counts, disk headroom and the last confirmed Git ref. Alert on a missing pulse for ten seconds, a missing worker heartbeat for 30 seconds, stalled checks or exhausted retry budgets. Restrict event and log access. Redaction is best effort.
- For a consistent backup, drain and stop writers including the web service. Capture SQLite with its backup API and the matching bare repository with all candidate refs. Save release receipts and configuration separately. Encrypt off-host, restrict access and store keys separately. Never archive model credentials, worker identity files or private keys in source control. Restart services and resume after checking both revisions.
- Restore to an isolated directory before opening ingress. Check SQLite integrity, run `git fsck --strict`, compare the refs with journaled landings and test replay. Restore the matching state pair on failure. Never seed a fresh journal under an existing target. If either side is missing, keep writes stopped and investigate.
- The current service serializes writes and reconstructs state from events. The Goals API bounds responses to 100 goals and supports page, query, zone and state filters. A test exercises 1,000 queued tasks. Concurrent throughput is limited by slots and quota. For larger installations use indexed projections, per-goal event subscriptions, durable object storage, a transactional scheduler with leader fencing and tenant-scoped service identities.
- Before a production deployment require authenticated operator sessions with access controls, restricted worker ingress, managed key rotation, independent verifier provenance, backups with a tested recovery objective and a deployment adapter with idempotent release IDs, observed revision checks and rollback ownership. Provisioning new cloud instances is outside the bring-your-own worker implementation.
