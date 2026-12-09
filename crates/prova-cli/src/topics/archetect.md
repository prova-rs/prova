# archetect — proving archetypes: render, verify, and render your local checkout

An archetype is code that writes code, so its proof renders it and holds the result to its
contract. `archetect` is built in (no declaration): it renders in-process through archetect-core,
headless, so a prompt with no answer and no default is an error naming the missing key, never a hang.

```lua
local out = archetect.render{
  source = "git@github.com:org/dotnet-rest-service-archetype.git",  -- or a local path
  answers = { project = "orders" }, switches = { "cdk" }, defaults = true,
}
t:expect(out:file("orders/Program.cs")):exists()
t:expect(out):is_fully_rendered()        -- no template markers left in any file or path
```

## `archetect.verify` — the standard checks in one call

```lua
archetect.verify{
  source = ".", answers = { project = "orders" },
  expected_files = { "orders/Program.cs" }, absent_files = { "orders/TODO" },
  yaml_globs = { "**/*.yaml" },                       -- each glob matches, each match parses
  build_steps = { "dotnet build" }, requires = { "dotnet >= 9" },
  covers = "docs/archetype.md#renders-a-service",     -- these checks back that claim
}
```

It registers a group of tests (layout, fully rendered, yaml manifests parse, build), sharing one
render. `archetect.verify(render_fixture, checks)` checks a render you declared yourself, so render,
verify and a black-box suite against the rendered service are one pipeline.

**A check backs a claim like any test.** `covers` is a string or a list for every check, or a table
keyed by check (`layout`, `fully_rendered`, `yaml`, `build`) for each its own:
`covers = { layout = "docs/a.md#layout", build = "docs/a.md#builds" }`. A key naming no check is
refused. So `prova attest` and `prova specs backfill` hold the render's shape to the spec
(`prova learn claims`).

## Local mode — archetect's `-l` in a proof

While you change an archetype, or one it composes, render your checkout instead of the pushed
source: `local = true` on a render (or on `verify`), or `prova --archetect-local` for every render in the run.
A git source whose repository name matches a directory under `locals.paths` renders from there,
never fetched. The paths are yours, read from archetect's own config (`archetect.yaml`, then
`etc.d/*.yaml`, the last that sets them winning), exactly as `archetect -l` reads them:

```yaml
# ~/.config/archetect/archetect.yaml
locals:
  paths: [~/src/org]
```

Off by default, and **refused under CI** (CI set): a CI run that rendered a checkout on someone's
disk would prove code no one pushed. `ARCHETECT_LOCAL=1` is the same switch, the one `-l` sets.
A local run's record names what it rendered locally and carries no tree, so `prova attest` refuses
it as evidence. Run again without local mode before you attest.

## Renders are cached and serialized

Remote sources fetch into archetect's cache (honoring `XDG_CACHE_HOME`, so a proof can isolate it)
and stay warm across runs. Renders in one process run one at a time; mostly cache hits after the
first. A slow first render is the fetch, not the archetype.

See also: `prova learn init` (scaffolding a project from an archetype) · `prova learn claims` (what
`covers` binds to) · `prova introspect archetect` (every option)
