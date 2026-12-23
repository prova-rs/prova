# prova-core

The engine under [prova](https://github.com/prova-rs/prova): everything the `prova` binary runs,
without the command line.

- **The Lua DSL.** Each proof file gets the `prova` global (`prova.test`, `prova.flow`,
  `prova.group`, `prova.fixture`) and the bundled modules — `shell`, `fs`, `http`, `grpc`,
  `docker`, `junit`, `terminal` and the rest — as injected globals.
- **Fixtures and scopes.** A fixture holds setup and teardown together and is shared at the scope
  it declares (test, file, run).
- **The runner.** A file's tests become a dependency plan run by a resource-aware async scheduler,
  and a suite runs many files across a pool of per-worker Lua states.
- **Reporters.** A run is a structured event stream, rendered by the console, JSON, TAP, JUnit and
  SARIF sinks.
- **The package system.** Manifest discovery, local and pinned git packages, and each package's
  private dependencies.
- **The ledger.** Claims, the account of what ran, ratcheted baselines and reuse of earlier
  verdicts.

The design lives in [`docs/design/`](../../docs/design/), starting with
[architecture.md](../../docs/design/architecture.md).
