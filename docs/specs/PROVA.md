# prova

A programmable, language-agnostic black-box acceptance-test runner: a real scripting language
(Lua) plus a real fixture model, shipped as a single static binary.

## 1. What it is

Prova occupies the black-box acceptance and integration layer. A proof brings a system into
existence (renders it, builds it, boots it), then probes it from the outside with shell, HTTP,
gRPC, filesystem and container assertions, with fixtures holding setup and teardown together.
Proofs are `*.prova.lua` files; a manifest (`prova.toml`, or `.prova/prova.toml` in a nook)
declares what to run, the profiles that run it, and the packages it takes.

It is not a unit-test framework (each language owns that inside itself), and not a single-protocol
tool. It runs a project's unit tests by deputing them (`prova run ut` conducts `cargo nextest` once
and adopts every case into the account), so one runner and one exit code hold the whole bar.

## 2. Its parts

- `crates/prova-core` — the engine: the Lua DSL, fixtures and scopes, the scheduler, the
  reporters, the package system and the ledger.
- `crates/prova-cli` — the `prova` binary: the command line, `prova init`, `prova learn`, and MCP
  mode for agents.
- `crates/prova-expect` — the assertion core every Lua host links.
- `crates/prova-archetect` — the `archetect` module, rendering archetypes in-process.
- `crates/prova-terminal` — the terminal kernel under the `terminal` driver.
- `crates/prova-clock` — the one clock: the system's in the binary, a hand-moved one in tests.
- `proofs/` — prova's own black-box proofs, run by prova against the binary this tree builds.

## 3. Where the claims live

This file is the overview. The normative design is [`docs/design/`](../design/), the spec source
the manifest declares: each claim there carries a `<!-- claim: id -->` anchor, and each proof
names the claims it covers. `prova owed` lists the claims no proof covers yet, and `prova attest`
says which ones the last run proved. Start with [foundations.md](../design/foundations.md) and
[architecture.md](../design/architecture.md).

## 4. Licence

MIT OR Apache-2.0, at your option: `LICENSE-MIT` and `LICENSE-APACHE`. Copyright Anemnez.
