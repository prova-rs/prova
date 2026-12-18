# Attest across records — one verdict from several CI jobs

**Status:** plan (2026-12-09). E reviewed it (2026-12-09): go to code, with the infra and reuse rules below added.

## The cost this removes

`prova attest` reads one run record: `last-run.json`, or nothing. A project whose proofs run in
more than one CI job can't gate on its claims without collapsing those jobs into one. A Go/Helm/kind
adopter hit this in two ways:

- **The cluster lane couldn't move into its own job.** It had to stay in the amd64 leg, after the
  unit and lint lanes, so the run that `attest` reads would hold every covering proof. The image
  builds waited for all of it.
- **The arm64 leg's results count for nothing.** Its run is a gate of its own, but no claim can be
  attested from it, so `attest` runs on amd64 only and says nothing about the other platform the
  images ship for.

## The shape

```
prova attest [<address>] [--record <path>]...
```

- `--record <path>` names a record that a run emitted with `prova run … --record <path>`. It is
  repeatable. CI uploads each job's record as an artifact, and the gating job downloads them all
  and passes each one.
- With no `--record`, nothing changes: `attest` reads `last-run.json` alone, exactly as today.
- With one or more, `attest` reads **only** the named records. `last-run.json` is never mixed in
  silently: the gate's evidence is exactly what the command line names.

## What a verdict means across records

The verdict per claim stays worst-first over its covering proofs, as `ledger::attest` is today. What
changes is how one covering proof reads when several records speak about it.

| A covering proof in the records | Reads as | Why |
|---|---|---|
| Passed (or reused) in at least one, red in none | **attested**, naming the record that ran it | A proof that ran in the cluster job and was deselected in the unit job is evidence. A deselection or a skip elsewhere doesn't veto a pass. |
| Failed, promised or flaky in **any** record | **red**, naming that record | Red wins. A proof that passes on amd64 and fails on arm64 is a platform failure, not a pass. |
| Failed with an **infra** cause (`prova.infra`, a missed lock slot, a host errno, an unmet `requires` under strict) | **neither red nor evidence**: attested if it passed in another record, otherwise "no evidence: infra in run-…" | An infra case says the host couldn't judge, not that the proof is wrong. If red-wins caught it, one starved leg would turn a claim red (E). |
| Passed in one record and failed in another | **red**, said as "passed in A, failed in B" | Not spelled `flaky`: flaky means one tree and one binary, and two legs are two hosts. The reader is told both outcomes. |
| Absent, skipped or deselected in every record | **no evidence**, with each record's own reason | Unchanged in substance: nothing executed it. |

Two rules guard the join:

1. **One tree.** Every record must carry the same `tree` fingerprint. Records from different trees
   are refused by name ("the records ran on different trees: run A on …, run B on …"), exit 78, never
   merged: a pass on yesterday's commit is not evidence for today's. A record with no tree is refused
   too. So is a filtered run (`--tags`, `--node`, `-k`), by name, whatever its tree: its filter may have
   reached the cases its proofs adopt, so a pass there can stand for a few of them. Each CI job runs a
   **profile** (`prova run cluster`) or names whole files.
2. **Every named record must load.** A missing or unreadable path is a config error (exit 78), not a
   record that is quietly skipped. A CI job that failed to upload its record must turn the gate
   red, not shrink the evidence.

Write each record **outside the checkout** (or under `.prova/var/`): a file the VCS doesn't ignore is
part of the tree, so a record written into the project between two local runs changes the second
run's tree. Separate CI jobs have separate checkouts, so this bites only locally.

Records may come from different prova binaries (the two legs install the same version, but nothing
requires it): the tree is what the claim is about.

## Output

The verdict line names the record that carried it, by run id, so a reader can find the job. A
reused pass names the run it was reused **from** (`Record::reused_from`), not the record that reused
it, so the reader finds the job that actually executed it (E).

```
  ATTESTED  docs/design/prova-checks.md#uninstall-leaves-nothing  — chart-install › … (run-…-cluster)
  NOT       docs/design/prova-checks.md#go-suite-passes  — go.prova › … passed in run-…-amd64, failed in run-…-arm64
```

The header says how many records were read: `prova: attest — 8 claim(s) over 3 record(s)`.

## Scope

- **In:** `prova attest` with and without an address, and a `junit:` deputed address (a failed or
  errored case in any record wins, a pass in any is evidence, anything else is neither, said per record).
  `prova evidence` (ATTESTED and GATED over the records) and `prova owed` (GATED only when every record
  held the proof back) take `--record` the same way, through the same join in `prova_core::ledger`.
- **Not joined:** reminders, DUE rows and cliffs stay this checkout's own: they read its last run and
  its flake ledger, never a record named.

## Where it lives

- `prova_core::ledger`: `attest_over(records: &[Record], bindings) -> Attested` beside `attest`,
  which becomes the one-record case of it. The tree check is a function there too, so MCP and any
  embedding host get the same refusal.
- `cmd_attest.rs`: parse `--record`, load each record with `ledger::read_record`, refuse on a tree
  mismatch, then call the shared join.

## Proofs, red first

In `proofs/spec/engine/` (beside the existing attest proofs), each a package that runs twice with
`--record` into two files under different selections:

1. A claim whose proof ran in record B only is attested with `--record A --record B`, and not with
   `--record A` alone.
2. A proof that passed in A and failed in B reads red, naming both runs.
3. Records from two different trees are refused by name, with exit 78; so is a filtered run's
   record, naming its filter.
4. A `--record` path that doesn't exist is refused, with exit 78.
5. A proof that failed with an infra cause in A and passed in B is attested; failed with an infra
   cause in A alone, it is "no evidence: infra in run-…", never red.
6. With no `--record`, the verdict is the last run's, as before (the existing proofs, unchanged).

## Settled

- **A red run is still evidence for the proofs that passed in it**, per proof, as `attest` treats
  one record today. A second rule here would make one record and several disagree (E).
