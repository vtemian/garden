# First delivery contract

One private operator, one control plane, one disposable Git repository. The sample project is Parcel. A goal sets an integer unit price and a flat fee. One task implements it, optionally after a predecessor lands. The web client holds no execution state.

## Trust and data flow

1. The operator uses an owner-only Unix socket. A request ID identifies each command. The event journal records the task, dependency, decisions, attempts, proposals, diffs, log lines, evidence and delivery. A writer transaction serializes transitions. Replaying a request returns the prior result. Reusing the ID with a different body fails.
2. A Linux daemon connects outbound. Only the operator can pair its identity with the exact advertised capabilities and capacity. The private TLS endpoint cannot invoke operator commands. No worker mounts the journal, Git target or operator socket. Server-side project and pool policy constrains assignment.
3. A builder receives a Git bundle, base, timestamp, goal and any recorded clarification or repair feedback. The restricted broker selects the local runtime and creates a fresh non-root, resource-limited container. Its disposable branch must be clean and committed. Only the proposed expression and commit ID cross back, along with bounded logs and usage.
4. The control plane reconstructs the exact commit from a fixed file and parent. A deterministic adapter interprets a restricted arithmetic grammar without importing the candidate. A passing first check queues independent verification. An authorized verifier in the same compute pool runs ZipCI on that candidate in a fresh offline Firecracker guest. The verifier has a separate identity, capability and pinned guest profile.
5. The host checks the report, executed job, uncached VM launch, output tree digest, source hash, input fingerprint and four answers. A successful guest process can still report a red formula. Two repairs are allowed. Infrastructure has a separate three-requeue limit. All build attempts count toward the eight-turn ceiling. Green waits for a decision pinned to the reviewed revision and proof.
6. Revalidate under the current policy before landing. Journal approval before moving Git. Publish by conditional fast-forward, read the ref back, and recover an interrupted write by checking the exact approved SHA. A moved base, policy change, stale proof or second approval of an already landed commit cannot advance the ref.

## Scheduling and recovery

One logical compute pool holds registered workers. Zones are names assigned during pairing. Neither the scheduler nor the daemon depends on particular hostnames. A project has a pool, concurrency limit and verifier profile. Each worker has a single project, one authority class and one to four slots. Drain stops new claims. Revocation interrupts active assignments. Builders and verifiers cannot take each other's work.

The daemon samples CPU, RAM, filesystem usage and 1/5/15-minute load every five seconds. The host decides when a heartbeat arrived. Only the newest sample is retained. A signed-in worker must separately renew each assignment. A random assignment ID, worker identity, task stage, deadline and role fence every write. After 30 seconds without renewal, Garden can requeue the work. Execution may repeat. Only the current assignment can advance the task. Control restarts preserve live assignments. Cancellation prevents acceptance immediately and the next renewal stops execution.

A checkpoint is the last persisted proposal, verdict, question or answer. A lost build restarts from the recorded inputs. A lost verification reuses the candidate. The disposable agent session itself is never copied. Candidates remain in the control-plane bare Git repository. Logs, proof artifacts and decisions remain in the remote journal.

## Boundaries for future adapters

Git backs the sample. The GitHub adapter reads an exact public reference and compares it with a deployment's live revision. Tig can implement the same revision interface. The gate contract binds repository, base, candidate, inputs, tool and artifact. The deterministic Parcel check is specific to this sample. Seedbed rules still need a project policy, authenticated execution and a real result reader. General repositories also need trusted build definitions and their own deployment and rollback adapters.

The staging workflow uses the Git revision and ZipCI manifest to verify Garden itself. This is separate from checking a Parcel proposal. Parcel delivery ends at a verified fast-forward in the disposable repository. Production services, infrastructure provisioning and paid models stay outside this deployment.
