# Resume — a red run costs its failures, not the suite

**Status:** plan (2026-09-22). Phase 1a is being built; 1b is designed here. **Phase 2 is built
(2026-10-29)** — see its section for what landed and where it deviates from the sketch.

## The cost this removes

Substrate's `prova run all` takes 17–22 minutes (measured on the Studio, 2026-09-21/22), and
three events currently cost that whole time again:

1. **One red case.** It is usually a load flake. The only honest re-attestation today is the
   whole lane, because `--last-failed` re-runs the failures and attests nothing about the rest.
2. **A killed run.** A daemon restart, a sleep or an OOM loses every verdict produced so far. The
   record is written once, at the end.
3. **A re-gate under a commit window.** Substrate's fleet now re-gates an overlapping landing
   while holding the fleet-wide landing lease, so every other machine's landing waits the length
   of that gate.

## The principle

A verdict is reusable exactly when **what produced it is unchanged**, and the record says it was
reused instead of pretending it ran. Every phase is the same rule with a finer key.

- **Phase 1** uses the coarsest sound key: the whole tree, the prova binary and the selection.
- **Phase 2** narrows the key to what a leaf declares it reads.

## Phase 1a — same-tree resume at the leaf

`prova run <lane> --resume` executes only the leaves that did not pass in the previous run of the
same lane over the same tree. Every other leaf is **reused**.

- **Tree fingerprint.** The record gains `tree`: a digest of every file in the working tree that
  is not ignored, covering path and bytes. jj lists them with `jj file list` (its snapshot counts a
  new file), git with `git ls-files -z --cached --others --exclude-standard` (the same set: a file
  not yet added is in, an ignored one is out). What prova writes itself (`.luarc.json`, `.prova/var/`)
  is never the tree, ignored or not. It is content, not a commit id: a `jj describe` does not change it,
  and an edited file always does. With no VCS there is no fingerprint, and `--resume` refuses.
- **Journal.** Each run appends one JSON line per settled leaf to `.prova/var/journal.jsonl`,
  after a header line carrying `run_id`, `tree`, `binary`, the spelled selection and the start
  time. A killed run leaves a valid prefix, and resume reads that prefix. A complete run's
  journal and its `last-run.json` agree.
- **Matching.** Resume takes the newest journal whose `tree`, `binary` and selection all equal
  this run's. Any mismatch **refuses** with exit 2 and names what changed. A resume that silently
  ran everything would hold its caller for the full suite while it believed it was resuming.
  The refusal teaches the two honest alternatives: run the lane, or use `--last-failed` for an
  inner loop that attests nothing.
- **What executes.** Every leaf the prior run did not record as passed executes: failed,
  skipped, promised and never reached. Their dependencies are pulled in as they are today.
- **What the record says.** A reused leaf is `Executed::Reused { from: <run_id> }`. `attest`
  counts it as evidence, because the same tree produced it. The summary gains `reused`, and the
  console prints `N reused from run <id> (same tree)`. A resumed record is COMPLETE (every leaf
  has an outcome, and each claim is judged over its carried leaves too), so a resume of a resume works, and each reused row keeps the run that first
  executed it.
- **What the JSON stream says** (2026-12-12). Each carried leaf is a `node_reused` event, sent before anything
  executes: `{path, outcome: "reused", from, warrant: "same-tree" | "inputs", file, line, tags}`. It is never a
  `node_finished`, so a reader that doesn't know it can't count it as a pass this run made. A conduct's deputed
  cases stay in the record of the run `from` names: a carried leaf conducts nothing, so this run adopts none.
  The record says where they are: `deputed_elsewhere` gives, for each carried leaf that had adopted some, that run
  and how many, so an empty `deputed` is never read as no cases. `attest junit:…` names the run too.
- **What a resume refuses to do.** It will not update baselines (`--update-baseline`), since a
  reused leaf took no measurement. It does not re-evaluate reminders, carrying the prior rows
  forward as a narrowed run does.

### Extra roots

A package's runs can read bytes outside its own repository. Substrate builds fleet, typhon and
anemnez-graph through `[patch]` PATH dependencies on sibling checkouts. The VCS-only fingerprint
cannot see those, so an edit to `../fleet` between a red run and its resume would carry passes
forward across bytes that changed. That was witnessed on 2026-09-22, when a sibling edit broke a
running gate.

`[resume] roots = ["../fleet", …]` names such directories, relative to home. The fingerprint digests
each root's own repository's tracked tree beside the package's, joined as `<pkg>+<root>+…`. A root
that cannot be fingerprinted refuses the resume, as a missing VCS does.

## Phase 1b — resume reaches the deputy

The expensive leaf is often a **deputy that conducts a whole suite**: Substrate's
`lib.workspace_junit` runs the workspace's nextest once, about 10 minutes, and one leaf adopts
every case. With 1a alone, a single red nextest case re-runs the whole deputy.

- `prova.resume` in Lua is `nil` unless the run is resuming. When it is, it holds the prior
  run's id and `deputed(verifier)`, which returns the prior run's adopted rows for that
  verifier.
- `junit.verify(t, { results = …, reuse = rows })` adopts the new conduct's cases plus the
  reused rows that the new conduct did not re-run. Reused rows are marked reused, with the
  prior artifact as provenance. A merged junit file is never written, because that artifact
  would claim cases ran that did not.
- Substrate's deputy narrows its nextest to the prior failures (a filterset of
  `test(=…)`), so a flake-red gate resumes in about a minute instead of 18.

## Phase 2 — input-keyed reuse across trees

A leaf or deputy declares `inputs`: globs, or a Lua function that returns paths. Its verdict key
is then the digest of those inputs' bytes, the binary and its own declaring file. With `--reuse`,
any prior green whose key matches is reused, even though the tree around it changed.

- Undeclared inputs are never reused, so the default stays the sound one.
- For Substrate, this is per-crate nextest deputies whose inputs are the crate's dependency
  closure, from `cargo metadata` plus `Cargo.lock` and the toolchain. A rebase onto a sibling's
  disjoint chain then re-runs only the crates that chain can reach. This is the phase that
  shortens the commit-window re-gate.

### Phase 2 as built (2026-10-29)

- **Declaration.** `inputs = { "<path or glob>", … }` is a test/flow/group option (in the closed
  `UNIT_OPTS`), package-root-relative; a group's inputs are inherited by every leaf under it. A
  directory stands for everything under it. Any other shape is refused at load, naming the fix.
  The Lua-function form of the sketch is not built: globs covered every case in hand.
- **What the tree ignores is never an input** (2026-11-03, `inputs-v2`). A wildcard or a
  directory reaches only what the `.gitignore` files inside the package root admit (none above it,
  no global or per-checkout excludes, so two checkouts agree; `.git`/`.jj` never read); a path
  named exactly counts whether ignored or not. Before this, `Sources/**` beside a SwiftPM `.build/`
  hashed 2 GB on every run, and that output changed every run, so the key never matched (Substrate's
  COSKit proof, 2026-11-02). Asking the VCS what is tracked was not taken: a jj workspace has no
  `.git`, and a file jj tracks that git's index has not seen would drop out of the key silently.
- **Key.** sha256 over length-prefixed parts: `inputs-v2`, the file-qualified leaf path, the
  declaring file's package-relative path and its bytes' digest, the prova VERSION (not the binary
  fingerprint, which carries the executable's path and mtime and would never match across
  checkouts), and a ROOT-RELATIVE digest of the inputs (`modules::digest_paths_relative`: each
  matched file's relative path, length and bytes, sorted; a pattern matching nothing contributes
  its text behind an absence marker). Two checkouts of the same bytes compute the same key;
  `fs.digest`'s absolute digest is untouched.
- **Tools** (2026-12-01, `inputs-v3`; ergon:E/prova-leaf-tools). `tools = { "rustc -vV", … }` is a
  test/flow/group option beside `inputs`, inherited as `inputs` is: command lines whose stdout
  joins the key, because a toolchain lives outside the tree (the 11-30 gates ran two nightlies
  across hosts, so a pass carried on `inputs` alone could be another compiler's). Each distinct
  tool is asked once per run, without a shell, bounded by `TOOL_WITHIN` (30 s), its process group
  killed past it. A tool that fails to start, exits non-zero or doesn't answer keys nothing: its
  leaves execute, and the run says `--reuse: tool "<cmd>" <why>: its leaves execute, never
  carried` once per reason. Never an empty answer keyed as if it were a version.
- **Declared or live** (2026-12-23). A leaf declares `inputs`, or says its verdict reads what no
  glob can name, with why: `inputs = { live = "it boots the daemon" }` (a live system, the clock,
  the network). A bare `inputs = "live"` is refused: live says why. A live leaf is never keyed or
  carried, and a live group makes every leaf in it live, whatever globs it or they declare; a
  leaf's own why wins over its group's. The listing (`prova --list --format json`) says each
  leaf's declaration as `inputs`: `declared`, `live` (with `live`, its why) or
  `undeclared`, so a standards rule can ratchet the undeclared leaves of a suite down to none.
  Proven by `proofs/resume/declared.prova.lua`.
- **Touched** (2026-12-23). `--touched <path>` (repeatable; `--touched-from <file>`, one a line;
  MCP `run { touched = [...] }`) runs what a change reaches: each leaf whose declared `inputs` or
  own proof file meet a touched path, and every leaf paths can't judge, which always runs: one
  that declares nothing, is live, names a variable (`env:<NAME>`), or keys on `cargo:dep-info`
  (what a build reads, or a variable's value, is no path list).
  A path meets a glob by its spelling, the path or one of its directories matching (so a deleted
  file meets the directory it was under), or by what the declared walk reaches, canonically (a
  change behind a link). An absolute pattern always meets. A touched directory stands for all
  under it: it meets any pattern that may reach inside it and names the proof files under it, and
  every leaf runs when it is the root, holds `.prova/` or a Lua helper, or can't be read. A path
  outside the root is met only through a link, and the run says how many there were. Every leaf runs when the change touches
  the manifest, `.prova/`, or Lua that is no proof file by its name (a `suite.lua`, a helper any
  proof may `require`), and the run says why. Otherwise it says
  `--touched: N met the paths, M ran regardless (…), K left`, and the record names each left leaf
  among its `deselected`, so a narrow green is never read as a whole one. A tool's answer (`tools`)
  isn't a path: a narrow run on another toolchain is the gate's to catch, which stays whole.
  Proven by `proofs/resume/touched.prova.lua`.
- **The verdict key** (2026-12-23, `inputs-v6`; D's terms, m/115259 and m/115296;
  `crate::reuse::key`). A pure digest over named parts, each of which moves it alone: the leaf's
  file-qualified path and proof file, its definition (the proof file's digest), its declared
  inputs' contents, its tools' answers, the variables it names, the host's parts, the run's
  packages and the Prova version. A variable is declared as an `inputs` entry, `env:<NAME>`, and
  keys on its value (`<unset>` when unset); a name that is no variable name is refused at load.
  The host's parts are read once a run: `rustc -vV` as the package root resolves it (the target is
  in it, or in `CARGO_BUILD_TARGET`), the selected Xcode (`DEVELOPER_DIR` or xcode-select's link,
  and its version.plist's bytes, read as files, never by running Xcode), the system's and the
  user's Nix profiles by the store paths they resolve to, and what cargo reads from the
  environment that changes a build (`RUSTFLAGS` and kin, `RUSTC`, `CARGO_BUILD_*`,
  `CARGO_PROFILE_*`, `CARGO_TARGET_*`). Where a build is put and how many jobs build it are left
  out, so a verdict isn't tied to one checkout or slot. Each part a host lacks is `absent`, a value
  of its own; a compiler that is there and doesn't answer keys nothing, and every leaf executes. The
  profile and features a leaf's command names are its definition. A package kept outside the
  project root joins by its content (the standards among them, so a changed rule reruns); one
  inside the root is the tree's, judged by the leaf's own inputs. The tree is not a part: a rebase
  that leaves every part alone carries. Proven by `proofs/resume/verdict_key.prova.lua` and
  `reuse::key`'s rows.
- **The verdict store's record** (2026-12-23; D m/115296, m/115471; G m/115301; `crate::verdict`).
  One verdict per leaf a run keys: the leaf, its key, the repo, the stage (local, sweep, gate,
  release), the job and host, the tree (recorded, never keyed), executed or carried and from which
  job, the outcome, start and duration, the live flag, why it ran when a green existed, the writer
  as the store attested it, and the store's signature over the record minus itself. Verdicts are
  a log kind of their own (`Kind::Verdicts`, `KIND_VERDICTS` on `prova.state.v1`), appended to
  `var/verdicts.jsonl` and owed to `[state] service` as appends keyed `verdict-<ms>-<uuid>`. A
  reader carries one only by `verdict::carryable`: a green that executed, from a leaf that isn't
  live, under the key it asked for, written by a writer it takes; everything else is refused by
  name, a red first. Prova makes and checks no signature: prova-state attests the writer and signs
  as it appends, and only a landing checks the signature.
- **A run writes its verdicts** (2026-12-25; D m/121821). Wherever a pass is filed for `--reuse`
  (a run with a tree, not planted, not updating snapshots, rendering nothing unpushed), the run
  appends one verdict per leaf it keyed and settled (`verdict::of_run`): a pass executed here is
  green, a carry names the run that executed it and that run's node, and a red, a flake or an open
  promise is written as a red, so it is never carried. A leaf with no key writes none. The repo and
  the stage are the conductor's to say, never inferred: `PROVA_REPO` (else the package directory's
  name) and `PROVA_STAGE` (`local`, `sweep`, `gate` or `release`; else `local`). A stage this build
  can't read writes none and says so. `started` is the run's start; the duration is the leaf's.
  Proven by `proofs/resume/verdicts_written.prova.lua`.
- **Reading other hosts' verdicts** (2026-12-25; D m/121821). The reuse store is the package's
  `[state]` store, so a run's verdicts are owed to a service it names, as its run records are, and
  sent from the outbox when one answers. `--reuse` carries this host's own passes first. Only when
  `[state] take_verdicts_from` names writers (off by default) does it ask the service, by
  `rpc Verdicts`, for the leaves it has no pass for, in calls of at most 64 keys and 8 records a
  key, inside the reply bound. A leaf is carried by the newest record `verdict::carryable` takes from
  a named writer, and a red or another writer's green is passed over. A `+reads` key is never asked:
  another host can't say what this one's build read. If the service doesn't answer, the leaves asked
  for execute and the run says how many. A service that predates the call, or no service at all, is
  said by name, and the run carries from this host's passes alone (`reuse::across`; proven by
  `proofs/state/verdicts_shared.prova.lua`). The verdict of a leaf the store didn't answer for says
  `why_ran: no-store-answer`, green or red, so a count of reruns tells an outage apart.
- **`cargo:dep-info`** (2026-12-01; ergon:E/prova-inputs-from-dep-info, `crate::cargo_deps`). A
  reserved `inputs` entry for a leaf that runs cargo. Its pass is filed with what its OWN run read,
  as cargo recorded it right after the run: every path in every dep-info `.d` file under the build
  directory (`cargo metadata`'s `build_directory`, else `target_directory`; classic and newer
  layouts both), each build script's `rerun-if-changed` paths resolved against its own package, the
  variables those scripts declared and the ones that change what cargo builds (`RUSTFLAGS` and kin).
  A later lookup re-digests that stored set, never the build dir as it is then (L m/60180, D
  m/60195): the dir holds whatever the last builds there compiled, which may be another command's,
  or pruned, so reading it at lookup could miss a file this leaf's command reads. The leaf's key
  covers what it declares beside the entry (`Cargo.toml`, `Cargo.lock`, `tools`) and ends `+reads`,
  so an entry without stored reads never carries it.
  A script that names no reads makes its whole package the input, as cargo itself does (the root
  package as `**`). A path outside the root is judged by value (D m/60136). Under a root something
  else pins, it's left out: `$CARGO_HOME/registry` and `/git` (the lock's checksum and rev), the
  toolchain's sysroot (`tools`), and the build dir (derived). Any other outside path joins by its
  absolute path and contents, such as a path dependency in a sibling checkout, which `Cargo.lock`
  records with no hash. Cargo's config files (`.cargo/config(.toml)` in the root and each ancestor,
  and `$CARGO_HOME`'s) are digested fresh from the root asked at, at filing and lookup alike. Sound
  because a file the next run of this command would newly read can only arrive through a change to
  one this run read, or to the manifests and lock. The stored set holds this command's reads (it
  is read after its own build) and may hold more, which only keys more. The key carries the paths
  as well as their bytes, so another read set is another answer. When the reads can't be taken
  after the run (no dep-info names the package, `cargo metadata` unanswered), the pass isn't filed,
  said once by name, and the leaf executes next time. Test-time reads no compilation sees (a test
  reading `docs/` at run time) are still the author's to declare as globs.
  **The leaf's cargo builds in the dir prova reads** (ergon:E/dep-info-leafs-own-build-dir, L
  m/60705). Dep-info paths are relative to the root that built them, and a build dir is shared
  (another checkout of the repo, an older build), so a dir the leaf's cargo didn't use can hold
  units genuinely fresh for this tree (an identical build script) and still lack what the leaf
  read. Two guards: (1) where prova launches a command (`shell.run`, `shell.spawn`), the run files
  `cargo:dep-info` only if EVERY command it launched is one prova can read (an allow-list, E
  m/62443, L m/62447, D m/62449): an argv command (a table, never a string run through a shell)
  whose program, resolved through PATH as the spawn would, is named `cargo`, running `build`,
  `check`, `clippy`, `test`, `doc`, `fmt`, `bench` or `nextest run` (after a rustup `+toolchain`,
  if any). No parse closes the alternative: reviewers found seven ways a command runs cargo in
  another workspace that a word-parse misses (`sh -c "cd ../other && cargo build"`,
  `cd ../other&&cargo` as one string, `./build.sh`, `make`, a subshell, `pushd`, `env -C`). So any
  shell string, any other program, `cargo run` (it runs arbitrary code), an alias or external
  subcommand (`cargo xtask`), and a flag before the subcommand (`cargo -C dir build`) files nothing
  for that run. An allowed command is still judged for naming its own build dir or workspace: a
  dir variable in its `env` set to another value than prova's own, `--target-dir`, a `--config`
  naming a dir, a `cwd` or `--manifest-path` outside the package. The run says its refusal once,
  naming the first command it couldn't read (`Summary::dep_info_elsewhere`). Judged per run, not
  per leaf, so it costs reuse, never a verdict.
  **What no parse of prova's own commands closes:** code those verbs run, a test binary or a
  `build.rs`, can itself launch cargo in another tree. It inherits the `CARGO_TARGET_DIR` and
  `CARGO_BUILD_BUILD_DIR` prova handed down, so it builds into our dir (Horai's black-box tests
  spawn cargo in temp worktrees, exactly so). Guard (2) leaves out such a unit when it would
  rebuild against this tree, but one that reads as fresh here joins the key as ours. The allow-list
  is not total; no row is owed for this, and it is said here so it isn't read as one. (2) Each unit is judged by cargo's own freshness
  rule against the tree as it stood when the run began: a `.d` naming a missing file, or a file
  newer than itself, or a script report naming a file newer than itself, is a unit cargo would
  rebuild here, so it's another tree's and left out. Every doubt keeps a unit, since a kept unit
  only keys more: a file changed after the run began, a directory a script names, a script's
  missing path (cargo reruns that script every build). A fresh build writes nothing to the dir, so
  freshness, not "written this run", is the test, and a warm dir where cargo built nothing still
  files. A dir holding nothing fresh is refused by name.
- **Store.** One JSON file per key (`{schema, path, run_id, at}`), written to a temp name and
  renamed, under `.prova/var/reuse/` — or, with `PROVA_VAR_DIR` set, `$PROVA_VAR_DIR/reuse/` at the
  override ROOT rather than the package-keyed dir beneath it, because that dir is keyed by the
  checkout's path and the point is for a fresh checkout (Herald's) to carry from the one that
  earned the pass. Every run that can honestly file one does — a plain gate seeds the store — and
  only an EXECUTED `passed` is filed (never a failure, skip, promise, or a pass the run itself
  carried, so an origin is always the executing run). Entries older than 30 days are pruned when a
  run files. Nothing is filed under `--falsify`, `--dep`, `--update-baseline` or `-u`.
- **Carrying.** `--reuse` looks up every input-declaring leaf's key; matches join the same filter
  `--resume` uses, so dependency closure (a carried leaf an executing leaf depends on runs again)
  and flow atomicity hold unchanged. It composes with `--resume` (a path either would carry is
  attributed to `--resume`, the stronger warrant) and with narrowing (`-k` etc.). One stderr line
  says `--reuse: N of M input-declared leaves carried forward`; zero matches simply executes.
- **Refusals (exit 2).** `--reuse` with `--update-baseline`, `--falsify` or a `--dep` override, or
  with no package home to hold a store.
- **Record (schema 4).** A carried leaf is `Executed::Reused` with `reused_from` naming the origin
  run, as in 1a, plus `reused_inputs: { path → key }` marking it input-keyed; `summary.reused_inputs`
  counts them (`reused` stays the total). The console prints `N reused (same tree)` and
  `M reused (inputs unchanged)` separately. `attest` accepts it as evidence and says "reused
  because its declared inputs are unchanged", never "identical tree".
- **Open.** An input-carried leaf is not journaled, so a later `--resume` of that tree re-executes
  it (unless `--reuse` is also given) rather than relabel an input-keyed pass "same tree". A carried
  leaf that would have SKIPPED here (an unmet `requires`) reads as reused, as under `--resume`. The
  declaration is the author's whole warrant: a helper module the proof `require`s, a subject binary
  built from the tree, a remote service — anything the verdict reads must be in `inputs` or the
  leaf must not declare them. Proven black-box by `proofs/resume/reuse.prova.lua`.

## Honesty rules (every phase)

- Reused never reads as executed: in the record, the console and `attest`, it names its origin.
- A key mismatch is a refusal, never a silent full run and never a silent partial one.
- Reuse only ever carries a **pass** forward. A failure always re-executes.
