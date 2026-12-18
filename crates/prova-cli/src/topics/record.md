# record — what did NOT run, and attesting an obligation against it

`0 failed` is the last thing an honest agent can say that is true and worthless. It is equally true
of a suite that proved everything and a suite in which every proof **skipped** for want of a docker
daemon, a broker, or a display. The failure count answers "did anything go red". Nobody was asking
that — they were asking "is this covered", and that answer lives in the negative space.

Every run writes a record of it:

```
.prova/var/last-run.json     # always; prova's own gitignored state
prova --record run.json      # ALSO here, for CI to keep as an artifact
```

It carries the counts, and then — individually, not summed — the paths behind the two counts that
mean *no evidence was produced*:

- **skipped** — reached a gate before the body (`requires` unavailable, a failed dependency), with
  the gate's own words for why.
- **deselected** — never in the run at all (`-k`, `--tags`, `--node`, `--promises`, `--falsify`).
  Narrowing a selection is the cheapest way there is to report green having tested nothing.

And a **verdict** — `"green"`, `"flaky"` or `"red"` — with the run's `flakes`: a test that failed and
passed on the same tree and prova is `"flaky"` in `executed`, never `"passed"`, and attests nothing.
Every flake event is also appended to `.prova/var/flakes.jsonl`, which no run ever truncates (docs/design/flakes.md).
`prova flakes` reads it by test and failed run, with its class once named (`prova flakes class <test> <failed-run>
<class> --why "…"`; `prova flakes classes` lists them). Readers go by `kind`: `flake`, `classed`, and `seen` (which
tests were ever red by their own assertion, and green since: `never_seen_red`, `first_green`, `prova learn effect`).

And each red leaf's own words, in **failures**, keyed as `executed` is, so a red can be read once
the console is gone:

```json
"failures": { "one › one is two": { "message": "expected 2, got 1", "line": 4 } }
```

A `failed` leaf keeps its failure here; a `flaky` one keeps the first line of the failure it passed
after. `cause` is `"infra"` when the leaf failed through `prova.infra(msg)`, or when its message says a
disk was full (`infra_kind` is then `"disk-full"`). A message past 4 KiB keeps
its tail, begins with `… `, and `cut` counts the bytes that went. A green run writes no `failures`.
Each leaf that executed has its own wall time in **executed_ms**, keyed alike; a reused or skipped one has none.

## attest — the question `owed` cannot answer

`prova owed` is static: it reconciles anchors against `covers` bindings and reports that an
obligation *has* a proof. Whether that proof ever RAN is a fact about a run.

```bash
prova                                          # produces the record
prova attest docs/design.md#drain-not-preemption
prova attest drain-not-preemption              # a unique bare id resolves too
```

```
prova: attest docs/design.md#drain-not-preemption
  ↳ NOT attested — a drain is not a preemption did not execute in the recorded run
    (requires "placement_broker" ("placement_broker" is unavailable))
```

Exit 1 when the obligation is not attested; exit 78 for a usage error — in CI a missing argument is a
broken pipeline, an unattested claim is a real finding.

**Only an executed, passing proof attests.** Skipped, deselected, absent from the record, failed,
flaky, still an open `spec`, or covered by nothing at all — every one of those is the absence of evidence.
Exiting 0 on "I found nothing to check" is the vacuous pass this whole line of work refuses. Where
several proofs cover one claim they are all obligations, not a menu: one skipped sibling is enough
to withhold the attestation.

**GATED** is a claim whose only missing proofs this host held back: a `requires` it answered no to
(the skip's `requires` field), or a switch not thrown (`switched_off`). A check that could not answer
is NOT. GATED fails by default; `--gated=warn` accepts it for one run, and `prova owed` keeps it listed.

## Reading it directly

The record is plain JSON and stable across runs, so a reviewer or a script can read it without prova:
```bash
jq '.summary, (.skipped[] | .path)' .prova/var/last-run.json
jq -r '.failures | to_entries[] | "\(.key): \(.value.message)"' .prova/var/last-run.json
```

## What it is not

- **Not signed.** The threat model is a careless agent, not a malicious one: a signature buys key
  management, not truth.
- **Not a gate.** Recording never changes a run's verdict, output or exit code.
- **Not a coverage metric.** It says what executed, not what was worth executing. Pair it with
  `prova learn falsify` — a proof that ran and cannot fail is its own kind of nothing.

See also: `prova learn claims` (the obligation) · `prova learn evidence` (the account) · `prova learn
verifiers` (where 'did it run' hides) · `prova learn secrets` (what a record masks)
