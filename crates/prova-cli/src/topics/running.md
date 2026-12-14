# running — selection is your scalpel

```
prova                        # the whole suite (manifest found by walking up)
prova -k MySQL               # nodes whose path contains MySQL (repeatable; !PAT excludes)
prova --tags '!build'        # by tag, own or inherited (repeatable; !tag excludes)
prova --node "exact › path"  # precisely the node a report named (implies its switch, if any)
prova --node "name"          # a suite member by its declared name: each member file's same-named test runs
prova -s heavy               # throw an opt-in switch: run the `heavy` class too (repeatable, a,b)
prova --last-failed          # exactly what was red last run — YOUR MAIN ITERATION VERB
prova --list                 # discover without running (respects selection)
prova --promises             # only promised tests — the open spec surface (`prova learn promises`)
prova tests burndown         # the implementing agent's loop: promises fall due (--promises --due)
prova <file-or-dir>...       # explicit paths bypass the manifest
```

Selection pulls dependencies in automatically, keeps flows atomic, and never provisions
fixtures for deselected work. Deselected ≠ skipped: the tally says `N deselected`. A selection
matching nothing is an error unless `--allow-empty`.

A test/group/suite marked `switch = "<class>"` is an **opt-in class**: off unless thrown (`-s`,
or `switches = [...]` on `[run]`/a profile — the doors union). The bare tally reports held-back
classes on one line ("switched off: ut (3) …"). Exact `--node` implies the throw; fuzzy `-k`/
`--tags` never do. Intent lives here, on the selection axis — `requires` stays the world's facts
(`prova learn capabilities`).

## Exit codes — what the loop keys on

| Code | Meaning |
|---|---|
| 0 | green (or green-with-skips) |
| 1 | at least one failure, a proof file that can't load included — or a FLAKY test (`--flakes=warn` reports one without failing), or a test never seen red (`--never-seen-red=warn`; `prova learn effect`). The change's |
| 2 | the host or the runtime, not the change: a `must_run` guarantee unmet (broken environment ≠ skipped test), an I/O or runtime failure (a report that can't be written, a child that won't start, a fetch that failed) Pace and retry |
| 70 | prova's own bug (sysexits `EX_SOFTWARE`), an uncaught panic in `main` included (printed as Rust prints it, then named; a panic a site joins or catches stays that site's): reported to prova's owner, never blamed on the change |
| 78 | prova's own usage or configuration error (sysexits `EX_CONFIG`): no `prova.toml` where one is needed, a manifest that doesn't read, an unknown profile, flag, topic or name, a malformed `must_run` expression, a package source that names both `path` and `git`, a selection that matched nothing, a `--resume` with nothing to resume. The change's (or the caller's) fault: nothing on the host fixes it |
| 141 | whoever read the output closed it (`prova locks \| head -1`): quiet, and never 0, since no one read a verdict |

## Output for machines

- `--format json` — JSONL events (node_started/node_finished with outcomes AND the test's
  `file`/`line`) for closing the loop without scraping. A carried leaf is a `node_reused` (`from` its run).
- `--format tap` · `--junit results.xml` (composes with any format; manifest `[run] junit =
  "path"` does the same with no flag) for CI dashboards.
- Inside GitHub Actions, failures auto-emit `::error file=,line=` PR annotations and a
  step-summary table (`--gha off` disables).
- Console output is a tree — file header, group/flow headers, indented leaves with `:line` —
  and a `failures:` recap at the end re-states each failure (full path + `file:line`) with a
  `prova --node "<path>"` rerun line — copy-paste it, don't grep. `-q` = failures (with their
  header chain) + recap + tally only. Color is TTY-only by default (`--color`, `NO_COLOR`).
- A run that pauses on something slow — an image pulling, a readiness gate — narrates it on
  **stderr** so it never looks hung (`--progress`, manifest `[run] progress`; `auto` is on for
  a TTY, off when piped). stdout stays exactly the report, so redirection is unaffected.
- `-j/--jobs N` is throughput ONLY — it can never change what a run means.
- `--timeout <dur>` caps every unit's wall clock for this run, OVERRIDING what each declares —
  the lever for a run whose declared bounds are themselves the problem. Per-test `timeout` stays
  the ordinary spelling; `idle_timeout` is its liveness sibling (`prova learn falsify`).
- `--resume` re-executes only what the previous run of this lane over the IDENTICAL tree did not
  pass. `--reuse` carries a prior pass of any test declaring `inputs = {…}` whose inputs are
  byte-identical, across trees. Both record carried leaves as `reused` (with the run that executed
  them, and which kind), never as `passed`; a failure always runs again.
- A test that FAILED and PASSED on the same tree and prova — across two runs of a lane, within a
  `--resume`, or by a deputy's own retry — is **FLAKY**: a concurrency defect, never load, never
  green (of another deputy's case, only that it failed and passed). The tally prints `K FLAKY`, a
  recap names each with both runs and a reproduce line, `last-run.json` says `"verdict": "flaky"`,
  and `.prova/var/flakes.jsonl` keeps every event (append-only). Exit 1 by default; `--flakes=warn`
  (or a profile's `flakes = "warn"`) reports without failing.
- `prova stress -E '<filterset>' --copies N [--par P] [--burners M]` reproduces one on purpose: each
  nextest case as N isolated copies (own short TMPDIR, own process group) beside CPU burners,
  built with `[stress] nextest = [...]` (the gate's own cargo flags). It writes
  `var/stress/<run>/summary.json`, appends disagreeing cases to the ledger, never `last-run.json`.

## Profiles and guarantees

`prova --profile ci` overlays `[profiles.ci]` on `[run]`. A profile's `must_run = ["docker"]`
turns "docker missing → skip" into "docker missing → FAIL": guarantees are what stop a
fully-skipped suite from exiting 0. `prova learn project` shows this package's profiles. A gate
says `--requires=strict` (`PROVA_REQUIRES=strict`): an unmet `requires` is infra, never a skip.

## The rest of the toolbox

- `prova eval '<lua>'` — one-shot probe in the full environment with a real `ctx`; everything
  it provisions tears down on return. `-` reads from stdin (unquotable payloads).
- Snapshots: `-u` rewrites; `--unreferenced warn|delete` on full runs.
- Plugin sources: `-U/--update` force-refresh, `--offline` cache-only.

CI is the same binary and the same suite: `uses: prova-rs/run-action@v1` — byte-identical to
your local run; that is the point.

See also: `prova learn pdd` (the loop it serves) · `prova learn locks` (what --jobs may not
change) · `prova learn verifiers` (deputed evidence) · `prova learn mcp` (the same grammar, as
tools)
