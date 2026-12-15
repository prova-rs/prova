# plant — falsifying with a defect in the code

A falsifier written in Lua breaks the *system*. Often the defect worth planting is in the *code*:
delete the check, flip the comparison, return early. `--patch` plants one as a unified diff, and
then every selected row is falsifiable — the patch is the falsifier, not only the leaves that
declare `falsified_by` (which do not run beside it):

```bash
git diff > /tmp/no-bounds-check.diff && git checkout -- src/   # write the defect, keep it as a diff
prova tests falsify --patch /tmp/no-bounds-check.diff --node "orders › rejects an empty cart" --runs 3
# …
# plant plant-1764391234567-4242: red on 3 of 3 runs (run-…, run-…, run-…); tree restored
```

- **The tree must be clean** — any change, untracked files included, is refused by name before
  anything is touched (commit or stash it): a plant restores the tree it found, so it must find
  the one you committed.
- **Green first.** The selection runs once on the clean tree, uninverted; every selected row (and
  every case a `--case` names) must be green there, or the plant is refused naming those that are
  not — a row already red, skipped or promised proves nothing by staying so. Narrow to the rows
  you mean. That run's record names `<clean tree>+baseline:<sha256 of the patch>`.
- **Only the selected rows are judged.** A row in the run only because a selected one `depends_on` it
  runs uninverted and gates its dependents as on any run, and the stamp says nothing of it. If the plant
  breaks that row, its dependents skip and the plant is not red: plant elsewhere, or select the row itself.
  A flow named at steps (`--node "<flow> › <step>"`) is judged at each: unnamed steps before the last
  named one run uninverted as setup, and the steps after it skip.
- **One tree, one owner.** A plant holds `.prova/plant/tree.lock` alone from before that check until
  the tree is restored; every ordinary run holds it shared. Neither waits: a plant beside a run, a
  run beside a plant, and a second plant are each refused by name. What the plant's own rows start
  (they carry `PROVA_PLANT=<id>`) runs as the owner.
- **Exact or nothing.** Every hunk's context and removed lines must equal the file at the stated
  line, byte for byte — no fuzz, no offset. Any mismatch refuses the whole plant, naming the file
  and the hunk, before a byte is written. Modify, create (`--- /dev/null`) and delete
  (`+++ /dev/null`) all plant; a path through a symlink is refused.
- **The tree comes back** on every exit: success, failure, a panic, Ctrl-C/SIGTERM. Before the
  plant lands, `.prova/plant/<id>.json` journals every touched file's original bytes, held under a
  flock for the plant's life, and every file is written whole (a temp file, fsynced, renamed over),
  so a crash leaves it before or after, never between; if prova is killed outright, the next prova
  started in the tree restores it and says `restored plant <id> left by a dead run` — and while a plant is live, whatever
  reads the tree there refuses with `a plant is running here: <id>`. A file edited after the plant is
  never overwritten: the refusal names the journal, what to compare and the `rm` that ends it, and
  `prova learn`, `--help` and `--version` still answer.
- **Each of `--runs N` is its own run**, with its own run id and record (at most 32: prova keeps that
  many runs by id). A planted record's tree is `<clean tree>+plant:<sha256 of the patch>` (`prova run show <id> --format json`), never the
  clean tree's, so a planted red is never a flake of the clean tree and nothing resumes across it.
- **Read `plant`, never `outcome`, on a planted run.** Its own rows are stored inverted and its adopted
  cases are not. `run show` says per row `plant: red` (in every run), `survived`, `hung` or `unjudged`,
  and for the run the whole plant's verdict, the files planted and the patch. It is stamped once, after
  the last run, with the tree back: a planted run without it (`plant: null`) proves nothing.
- **A row that fails for its environment is unjudged, never red**: `prova.infra` under a plant (a tool
  that can't read what the plant broke, a daemon that went down) keeps its cause and is not inverted. So is
  a row that reads an account (`junit.load`) that held cases on the clean tree and none here. Accounts
  are compared by the path asked for, so two readers still look red where the build broke: one whose
  path differs each run (a fresh temp file), and one that parses the XML without `junit.load`.
- **Deputed rows** (`prova run ut`, `cargo.verify`): the conduct runs the whole module, fresh (the
  conduct cache never serves a plant). `--case <pattern>` (repeatable, a substring of
  `suite#name`) names the adopted cases the plant must turn red, judged one by one: a named case
  that FAILED under the plant is red, one that passed is vacuous. A conduct that adopted no case
  where the clean tree's did has nothing to invert: `the plant does not build`, with or without
  `--case`, is never a proof.
- **A planted hang meets a 30-minute wall by default.** Falsify's liveness bound is off under a
  plant — a module's conduct asserts nothing for minutes while it works — so a row that declares no
  `timeout` is a `VACUOUS-HANG` after 30 minutes. `--timeout <dur>` (or the row's own `timeout`)
  makes it sooner.

The last line says what the plant left; the exit is 0 only when every run was red for every
selected row.

## Over MCP — a named job

A plant takes as long as its runs do, so over MCP it is a detached job: `run` with a `patch` starts
`prova tests falsify --patch …` with the same selection fields and answers at once, and `job` asks
what became of it, waiting inside the call up to `wait_s` seconds (default 10, at most 20):

```
run { falsify = true, patch = "/tmp/no-bounds-check.diff", nodes = ["orders › rejects an empty cart"], runs = 3 }
# → { job: "plant-1764391234567-4242", state: "running", log: "…/running/plant-….log", said: "ask with job { … }" }
job { name = "plant-1764391234567-4242" }
# → { state: "done", exit: 0, pass: true, last_line: "plant …: red on 3 of 3 runs (…); tree restored", runs: [{ run_id, verdict }] }
```

`state` is `running` (ask again), `done`, or `died`: its process is gone and left no outcome, so read
its log — the next prova in the tree restores what it planted. Asking is repeatable, and the record
(`<var>/running/<job>.json`) outlives the server. Started with a `package`, ask with the same one.

A server may start beside a live plant. `job`, `learn`, `introspect`, `packages`, `status` and `down`
answer; whatever reads the tree is refused by the plant's id until it is back.

See also: `prova learn falsify` (the inversion, `VACUOUS-HANG`) · `prova learn record` (`run show`)
