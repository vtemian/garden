# Garden

Garden is a server-side work queue and review console for autonomous software changes. A client submits a goal, follows the work and decides whether to land the exact revision that passed independent checks. Closing the browser leaves the work running.

Start with the [Factory extraction inventory](docs/extraction.md) and [staging contract](docs/architecture.md). The first target is a disposable Git repository. The scope of its checks is deliberately narrow.

See [private staging operations](docs/operations.md) for worker enrollment, isolation, ZipCI checks, deployment and recovery. The control process is `garden.control`. Run the console with `garden.web` and pair independent Linux daemons running `garden.worker`. The current sample requires a builder and an approved ZipCI verifier.

On a Linux host with Python 3.12 and Git, run `python3 -B -m unittest discover -s tests`. Set `GARDEN_TEST_PROVIDERS` to an offline builder configuration to include the real Codex CLI smoke test.
