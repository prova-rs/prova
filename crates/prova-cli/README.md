# prova-cli

The `prova` binary: the command line over [prova-core](../prova-core/), and the way most people
and agents reach prova.

- `prova` runs the suite the manifest declares; `prova run <profile>` runs a named profile, and
  `prova run --list` lists them.
- `prova init` scaffolds a package from the archetype catalog, and `prova ide setup` wires editor
  support for the Lua DSL.
- `prova learn`, `prova eval` and `prova skill` teach the binary's own documentation, computed for
  the package it runs in.
- `prova mcp` serves the same verbs as MCP tools, for a coding agent.
- `prova owed`, `prova specs` and `prova attest` read the spec ledger: which claims are still
  unproven, and which the last run attested.

Installing it is in the [repository README](../../README.md#install).
