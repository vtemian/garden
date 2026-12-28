# First delivery contract

One private operator, one server, one disposable Python pricing project. A goal specifies unit price and a flat fee. One task implements it, optionally after a predecessor lands. The server owns the repository, event database, policy and execution lifecycle. The web client has no work queue of its own.

1. Intake records an idempotent request. An ordered SQLite event stream is the source of truth for goals, dependencies, attempts, decisions, artifacts and delivery. Serialize writers. A replay must reproduce the same state after restart.
2. A trusted supervisor claims ready work and fences late results. Launch each provider turn inside a disposable, resource-limited worker. Keep the Git target, event store, verifier and socket outside. A worker can propose code or ask a question. It has no endpoint for writing status or approving work.
3. Reconstruct the proposed commit independently from a fixed file and parent. A deterministic sample verifier checks the restricted expression against the contract without importing candidate code. Record the diff, input fingerprint, exact commit and all required results. Never present these checks as Seedbed or ZipCI.
4. Red evidence drives bounded repair. Expose waiting, failure, rejection, cancellation and retry. Green waits for an explicit decision pinned to the reviewed revision. Recheck before landing. Journal intent, move the ref conditionally and reconcile interruptions from Git.
5. Exercise the browser, close the client during work, interrupt a lease, restart the host processes, replay a duplicate and try a stale decision. Compare the delivered SHA to the independent Git ref. Retain the event history as evidence.

## Integration seams

Provider adapters translate one turn into a proposal, question or typed error. Source adapters resolve revisions and publish conditional updates. Git backs the sample. GitHub checks must resolve the exact target revision, with repository rules and required reviews intact. Tig can implement the same contract later. A verifier supplies a gate manifest and evidence, including tool identity and input digests. ZipCI artifact attestations and Seedbed rules belong here. Deployment adapters must reconcile the observed live revision and health before claiming delivery. No production deployment is part of this sample.
