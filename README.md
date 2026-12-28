# Garden

Garden is a server-side work queue and review console for autonomous software changes. A client submits a goal, follows the work and decides whether to land the exact revision that passed independent checks. Closing the browser leaves the work running.

Start with the [Factory extraction inventory](docs/extraction.md) and [staging contract](docs/architecture.md). The first target is Parcel, a disposable Git repository with one function in `price.py`. Prices are sample integers with no billing or external payment system.

## Try a goal

1. In **Compute**, connect a Linux builder and an independent AMD64 ZipCI verifier. Check both runtime fingerprints. On a [configured private builder](docs/operations.md#agent-sign-ins), open **New goal → Choose agent** and sign in to Codex or Claude Code. Manage accounts from the worker's details in **Compute**.
2. In **New goal**, try “Charge 7 per parcel.” Answer the question about the fixed fee with “3 once per order.” Choose amounts that differ from the current formula.
3. Check the proposed result, the deterministic rules and the human review criterion. Use **Keep refining** for corrections. **Confirm goal** authorizes a build.
4. Follow assignments on the **All goals** timeline. Select a goal to inspect its route, logs, checks, diff and decisions. During a build, **Compute** shows the checked-out environment and host load.
5. Review the exact candidate. **Approve & land** updates the sample's main branch. **Reject** leaves the branch alone.

See [private staging operations](docs/operations.md) for worker enrollment, isolation, ZipCI checks, deployment and recovery. The control process is `garden.control`. Run the console with `garden.web` and pair independent Linux daemons running `garden.worker`. The current sample requires a builder and an approved ZipCI verifier.

On a Linux host with Python 3.12 and Git, run `python3 -B -m unittest discover -s tests`. Set `GARDEN_TEST_IMAGE` to the pinned native Docker image ID to exercise a real Git checkout and a simulated model reply. The suite never spends model usage. Run `node --test tests/*.test.js` with Node 22 for the console tests.
