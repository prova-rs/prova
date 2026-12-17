# package-authoring — package a module others require()

Scaffold: `prova init package` (see `prova learn init`). ONE archetype, two shapes, decided by
WHERE you run it: inside a package it scaffolds a LOCAL package into the `packages` directory
(core files only, `require()`-able with zero declaration); outside — or with `-s standalone`
anywhere — a repo-ready STANDALONE package (core + LICENSE/CI/.version-line) consumers pin as a
git dep. Same core either way, so graduating local → standalone is a directory move. Every
package is a prova package — its manifest is a `prova.toml` with a `[package]` section, and it
self-tests with its own proofs (a LOCAL package's manifest makes it a nested-package boundary,
so its proofs stay out of the owning project's suite — run them from inside its directory).

```
my-package/
  prova.toml          # dual-role: run manifest + package declaration
  init.lua            # the namespace table (entry point)
  library/<name>.lua  # LuaCATS stub — REQUIRED for introspection + IDE to see you
  proofs/             # the package's own self-test
```

```toml
[package]
name        = "greet"
entry       = "init.lua"          # precedence: consumer entry= > [package] entry > init.lua > <alias>.lua
description = "..."
[[package.topologies]]            # optional: advertise topologies by name
name = "vm"
factory = "topologies.vm"
requires = ["prlctl"]
[requires]
prova = ">=0.30.18"               # compat-gated against the running prova: see "Choosing the floor"
```

## The contract

- Return ONE namespace table. Context-first calls: `greet.thing(ctx, opts)`.
- Resource packages follow the facet grammar — `client` / `container` / `wait_for` / `mock` —
  so consumers already know your shape. `prova package lint <file>` checks it (Resource vs
  Library classification, malformed facets, missing stub).
- Lifecycle through the context: `ctx:manage(handle)` for anything with `:stop()`/`:close()`;
  never leak a process/container past the scope.
- The common body is one call: `prova.containerized{ name, image|build, port, env, url, client,
  wait }` — provision, wait, manage, and return the `{ client, url, container, host, port }`
  trio.
- A verb that changes provisioned state returns only when the change is observable THROUGH THE
  SEAM THE CONSUMER WILL USE — the provisioner's exit code is not that seam. `prova.retry` the
  consumer-visible check; a CLI that "completed" may have handed off to a store that syncs later.
- Private dependencies: a `[dependencies]` table in the PACKAGE'S own prova.toml (e.g.
  `inner = { path = "deps/inner" }`) — isolated from consumers, no version bleed.
- Ship `library/<name>.lua` (`---@meta <name>`) — it is what makes your API answerable in
  editors; lint warns without it.
- Files the package ships (fixtures, templates, a helper script) are found through `pkg.dir`, the
  absolute directory holding the package's entry file, wherever a consumer pins it from:
  `pkg.dir .. "/fixtures/token.json"`. `prova.root` is the CONSUMER's root, never yours. `pkg` is
  bound only in the package's own chunks (its entry and what it `require`s), on a run and under
  `prova package lint` alike; `plugin` is its deprecated spelling. `prova introspect pkg`.

## Choosing the floor

`[requires] prova` is the oldest prova your package works on: the highest "since" among the APIs
`init.lua` and its proofs call, options included. `prova introspect <name>` shows each one:
`since 0.30.18` is the first release that had it; `stubbed since 0.16.0` is the first whose stubs
carried it, an upper bound, since it may have worked earlier. Set the floor too high and the package
refuses consumers it would work for; too low and it fails at run time for them instead.
`prova package lint` checks the module functions you call (not methods or options): a floor below
one's `since` fails, naming the floor to write; below a `stubbed since` it warns.

## Where packages live, nearest first

| Stage | Where |
|---|---|
| Package-local (this repo only) | a dir under `[run] packages` — requirable by name, zero declaration; `prova init package` in-package scaffolds one |
| Shared, pinned | its own repo (`prova init package -s standalone`); consumers declare `[dependencies] name = "owner/repo@ref"` |
| A local file while incubating | `[dependencies] name = "./packages/name.lua"` or `-P name=./...` |

Self-test it like any package: `prova` inside the package repo runs its proofs against its own
namespace. Consumers' `[requires] prova` gate protects them from your future breakage.

See also: `prova learn secrets` (what prova masks, and what a package must still do) · `prova learn packages` (the consumer's half) · `prova learn project` (the manifest one
carries) · `prova learn init` (the archetype for it)
