# Garden

Garden is a server-side work queue and review console for autonomous software changes. A client submits a goal, follows the work and decides whether to land the exact revision that passed independent checks. Closing the browser leaves the work running.

Start with the [Factory extraction inventory](docs/extraction.md) and [staging contract](docs/architecture.md). The first target is Parcel, a disposable Git repository with one function in `price.rs`. Prices are sample integers with no billing or external payment system.

## Try a goal

1. In **Compute**, connect a Linux builder and an independent AMD64 ZipCI verifier. Check both runtime fingerprints. On a [configured private builder](docs/operations.md#agent-sign-ins), open **New goal → Choose agent** and sign in to Codex or Claude Code. Manage accounts from the worker's details in **Compute**.
2. In **New goal**, try “Charge 7 per parcel.” Answer the question about the fixed fee with “3 once per order.” Choose amounts that differ from the current formula.
3. Check the proposed result, the deterministic rules and the human review criterion. Use **Keep refining** for corrections. **Confirm goal** authorizes a build.
4. Follow assignments on the **All goals** timeline. Select a goal to inspect its route, logs, checks, diff and decisions. During a build, **Compute** shows the checked-out environment and host load.
5. Review the exact candidate. **Approve & land** updates the sample's main branch. **Reject** leaves the branch alone.

See [private staging operations](docs/operations.md) for worker enrollment, isolation, ZipCI checks, deployment and recovery. Garden runs one Rust binary as separate processes. The control plane, operator API and scheduler live in `src/`, the outbound daemon and independent verifier in `crates/worker/`, and the trusted broker and isolated agent runtime in `crates/execution/`. The browser uses strict TypeScript in `console/` with static HTML and CSS in `garden/static/`. Generated JavaScript stays in `dist/`. ZipCI checks the source layout before producing a release manifest.

## Build and test

On Linux use a current stable Rust toolchain with rustfmt and Clippy, a C compiler, Git, curl, OpenSSL, Bash and Node 22 with npm.

```sh
cargo fmt --all -- --check
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked --release
npm ci --ignore-scripts
npm test
```

`npm test` builds the production modules, type-checks console tests and runs them. The Rust suite includes a loopback TLS test with two worker clients, a control restart and an expired lease. With the pinned native Docker image available, `target/release/garden exercise "$image"` runs an offline checkout with a fixture model response. These checks use no paid model calls. The real ZipCI gate requires the dedicated KVM verifier.
