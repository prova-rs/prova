# Prova — The Package Manifest (`prova.toml`)

> The authoritative schema reference for the manifest and its resolution rules. The live,
> package-specific rendering of this material is `prova learn project` — that topic computes YOUR
> package's actual proof locations, packages, and topologies at call time; this doc is the durable
> contract behind it. Source of truth in code: `crates/prova-cli/src/manifest.rs` (schema) and
> `crates/prova-cli/src/home.rs` (discovery).

A prova **package** is a directory tree with a manifest. The manifest declares *what to run and
how* — so `prova` with no arguments runs the configured suite, and CI is just `prova`.

## Where the manifest lives (and what "home" means)

Four layouts; the **home** is the project ROOT in every case:

| Manifest file | Home (root) | Shape |
|---|---|---|
| `prova.toml` | the dir holding it | flat — prova at the root |
| `.prova.toml` | the dir holding it | flat, hidden — one file, out of sight |
| `prova/prova.toml` | the dir **above** `prova/` | nested visible — config tucked in a nook |
| `.prova/prova.toml` | the dir **above** `.prova/` | nested hidden |

<!-- claim: paths-resolve-against-home -->
Every manifest-relative path (`proofs`, `config`, `packages`) and generated artifact
(`.luarc.json`, the `.prova/var/` state directory) resolves against the home, never against the
manifest's own directory.

<!-- claim: nearest-manifest-wins -->
Discovery walks **up** from the working directory and the **nearest manifest wins**, so `prova`
runs correctly from anywhere inside the package — including from inside the nook (a bare
`prova.toml` found in a directory named `prova`/`.prova` roots at the parent).

<!-- claim: one-manifest-per-directory -->
Two manifest variants in one directory is an error ("keep exactly one").

<!-- claim: nested-package-isolation -->
A nested manifest deeper in the tree is its own independent package; proof discovery never
crosses into it.

## `[run]` and `[profiles.<name>]`

<!-- claim: profile-overlay-semantics -->
`[run]` is the default profile; `[profiles.<name>]` (selected with `--profile <name>`) overlays
it. Every field is optional. Overlay semantics: a profile field **replaces** the base's when
present — except `env` (base then profile, profile wins per key), `dependencies` (overlaid per
name, profile wins), and `must_run` (**union**, strictly additive: a profile promises *more* than
the package baseline, never less).

<!-- claim: knob-precedence -->
Where a CLI flag or environment variable exists for the same knob, precedence is uniformly
**CLI flag > env var > manifest > auto-detect**.

| Key | Default | Meaning |
|---|---|---|
| `proofs = ["proofs"]` | `["proofs"]` | Directory-**NAME** patterns (basename globs, NOT paths): every matching directory anywhere below the root holds `*_test.lua` / `*.test.lua` proofs. A matched directory owns its whole subtree (no re-matching inside). Discovery skips hidden dirs, `prova`, `target`, `node_modules`, `vendor`, `dist`, `build`, `testdata`, and nested packages. The pattern `"."` is the flat escape hatch: the root itself is a proof dir. |
| `packages` | *none* | THE directory of this package's own packages, root-relative. Deliberately singular, and no default — undeclared means nothing is scanned. Anything from elsewhere gets a name and a pinned source in `[dependencies]`. A profile's value replaces (never adds). |
| `config` | `prova.lua` | **DEPRECATED** ([capabilities.md](capabilities.md), [deprecations.md](deprecations.md#retire-capability-companion)). The Lua companion loaded once, pre-suite — where `runtime.capability(name, fn)` registered package-wide capability predicates before `[capabilities]` existed. Still honored, and every registration teaches its replacement. Path is home-relative; override per run with `--config PATH` > `PROVA_CONFIG` > this key. The key, the flag, the env var, and the companion retire together. |
| `jobs` | `1` | Concurrent **suites** (`-j/--jobs` wins). Throughput only — it can never change what a run means. |
| `format` | `console` | `"console"` \| `"json"` (JSONL event stream) \| `"tap"`. `--format`/`--json` win. Never auto-switched when piped. |
| `color` | `auto` | `"auto"` \| `"always"` \| `"never"` — console color. `--color` > `PROVA_COLOR` > this key; `auto` additionally honors `NO_COLOR`/`CLICOLOR_FORCE` and never styles a non-terminal. |
| `progress` | `auto` | `"auto"` \| `"always"` \| `"never"` — activity narration during blocking pauses (image pulls, readiness polls, captured commands). **stderr only**, so it can never affect `--format json`/`tap`; that is why it is safe on by default. `--progress` > `PROVA_PROGRESS` > this key, and `--quiet` implies `never` unless `--progress` is explicit. |
| `quiet` | `false` | Only failures (with their header chain), the recap, and the tally. `-q/--quiet` can only *enable*. |
| `flakes` | `"fail"` | `"fail"` \| `"warn"`: what a run whose only blemish is a flake exits (1, or 0 with the verdict still `flaky`; [flakes.md](flakes.md#exit)). `--flakes` wins. |
| `github` | `auto` | The GitHub Actions sink: `::error file=,line=` PR annotations + a `$GITHUB_STEP_SUMMARY` table, composing with any `format`. `"auto"` turns on when `GITHUB_ACTIONS=true` **and the run is the job's own** — annotations and the step summary are job-scoped resources, so a run nested inside another (`PROVA_RUN_DEPTH > 0`, stamped on every process prova spawns) leaves them to its parent and reports through its exit code instead. `"on"` forces the sink at any depth. `--gha` > `PROVA_GHA` > this key. |
| `junit` | *none* | Also write a JUnit XML report to this home-relative path (suite named after the package; file/line/timestamp/assertions attributes). `--junit PATH` wins. |
| `[run.env]` | `{}` | Environment applied before the run — the same suite targets ephemeral containers locally and real endpoints in CI by profile-swapping this table. |
| `[profiles.X.packages]` | `{}` | Profile-scoped packages overlaid on package `[dependencies]` (profile wins on a name). The principled home for CI-only capabilities: pinned in-repo, so `--profile ci` resolves identically everywhere. |
| `must_run = ["docker", "dotnet >= 9"]` | `[]` | Capabilities this context **GUARANTEES**, checked as a precondition before anything runs. Same expression grammar as a test's `requires` — but where an unmet `requires` skips, an unmet guarantee **fails the run** (exit 2, the host's; a malformed expression exits 78, the change's): a broken environment must not read as a green suite. Unions across base + profile. |

## The other tables

| Table | Meaning |
|---|---|
| `[suites.<name>]` | An explicit suite: `paths = [...]` (dirs/files whose test files all share ONE Lua state — live `Scope.Suite` fixtures) plus optional `setup = "path/suite.lua"`. The zero-config alternative is a directory's own `suite.lua`, which groups that directory's test files (directory-scoped, not the subtree). |
| `[dependencies]` | `name → source`, package-wide. Source forms: a local path string; `"owner/repo@ref"`; or `{ git\|path, tag\|branch\|rev, module }` (`module` defaults to `<name>.lua` then `init.lua`). `require(name)` in any proof resolves through this. |
| `[sources]` | `alias → base` (`github:acme` or a base URL) so packages can say `"acme:prova-redis@v1"`. |
| `[topologies.<name>]` | `package` (required) + exactly one of `topology` (the package's advertised name) or `factory` (dotted path), optional `requires` and `options` (passed to the factory), `startup` (how long it needs to come up), and `scope` — `"file"` (default: one instance per declaring proof file) or `"run"` (one instance for the whole run, shared by every declaring file; see docs/design/topologies.md#run-wide-topology-is-provisioned-once). Sugar for `prova.topology(name, require(package).<factory>)` — the name `prova up <name>` and proofs both address. |
| `[luals]` | `manage = "auto"` (default) \| `"always"` \| `"never"` — the `.luarc.json` pointer policy. `auto` creates when absent and reconciles non-destructively when present (silent in the steady state; a JSONC file it can't parse gets a hint). `never` is the right setting when a repo deliberately commits a hand-maintained `.luarc.json`. Annotations themselves always sync to the shared machine cache. |
| `[stress]` | `nextest = ["--workspace", "--features", "x/y", "--profile", "prova"]` — the `cargo nextest list` args `prova stress` builds and lists with when its command line gives none after `--`. The gate's own build flags belong here: a stress binary built with other features is another binary (docs/design/flakes.md#stress-mode). |
| `[cliffs]` | `skipped_after = "1d"` (the default; `[updates]` duration syntax) — a proof skipped in every run that observed it for this long, over at least two runs, is said by name at the end of a console run and in `prova owed`: `<node> never ran since <date> (<runs> runs skipped): <its latest skip reason>`. Attention, never a red. The fold of every run's skips is kept in `<var>/last-skips.json`, per state dir (so per host under a gate's `PROVA_VAR_DIR`, until the state service shares it). |
| `[updates]` | Git-source freshness for `[dependencies]`: `interval` (default `"1d"`; `"12h"`/`"30m"`/bare seconds), `force` (also `-U/--update`), `retention` (default 90 days for unused materialized trees). `--offline` forbids the network entirely. |
| `context = ["docs/agent.md"]` | **Top-level**, not under `[run]`: team docs (home-relative, `~/` expands) served by `prova learn` as `ctx:<stem>` topics — the project's own doctrine on the same discovery rail. A declared-but-missing file is reported loudly. |

<!-- backlog: luarc-merge-nested-keys recorded=2026-08-19 -->
**`.luarc.json` reconcile is blind to the nested key dialect.** LuaLS accepts two spellings of
the same config — flat dotted keys (`"workspace.library"`) and nested objects
(`"workspace": { "library": ... }`) — and editor-generated files commonly use the nested form.
`merge_luarc`, `luarc_is_ours`, and `write_fresh_luarc` (prova-cli `annotations.rs`) speak only
the flat dialect: merging into a nested-style file inserts a *second, flat* `workspace.library`
and `runtime.version` alongside the user's nested `workspace`/`runtime` objects, and the
duplicate-spelling file's interpretation is ambiguous in LuaLS — the nested object can shadow
the flat key, silently dropping the annotations library. Witness (Substrate, 2026-08-19): a
nested-style `.luarc.json` accumulated both `"runtime": {"version"}` AND `"runtime.version"`,
plus a nested `workspace` object shadowing the flat `workspace.library` — every prova module
global (`shell`/`fs`/`json`/`junit`) flagged undefined across `proofs/*.prova.lua` until the
file was hand-normalized. The `auto` policy's promise is "reconciles non-destructively", but a
merge that preserves the user's bytes while corrupting the file's meaning is destructive where
it counts. The fix wants: detect the file's dialect and merge in kind (write into an existing
nested `workspace`/`runtime` object rather than beside it), treat both spellings as the same
key in `is_ours` and the reconcile sweep, and never emit a file carrying both spellings of one
key.

<!-- claim: switches-not-env-capabilities -->
**Opt-in test classes want a first-class switch, not an env-var capability.** Three gates in this
repo (`soak`, `quality`, `ut`) express the same intent fact — "someone asked for this expensive
class" — by conscripting the capability axis: a capability predicate probing an env var, the env
var set in a profile's `[env]`, `requires = { "<class>" }` on every test, `must_run` in the
profile. Four pieces, three files, and `prova capabilities` misreports intent as a host gap ("ut
UNMET" on a machine that lacks nothing). Capabilities are for **world** facts; intent belongs on
the **selection** axis — the lane model's own distinction. The primitive: `switch = "<class>"` on
a test or suite (archetect consonance is deliberate — its `-s` switches toggle optional
functionality the same way; the two tools should rhyme). A switched test is **off unless thrown**
— fail-closed at the declaration site, unlike a tag whose exclusion must be remembered in `[run]
tags = ["!…"]`. Doors to throw it, matching the `heed_reminders` three-door shape: a profile
(`[profiles.ut] switches = ["ut"]`), the CLI (`prova -s ut`, ad hoc), `[run]` for a repo where a
class is on by default. The bare run reports switched-off classes as ONE summary line ("switched
off: ut (3), quality (3), soak (2) — throw with -s or a profile"), which teaches better than N
SKIP rows and truer than silent deselection. `requires`/`must_run` keep their proper job — world
facts only (`cargo-nextest`, `docker`) — and the strict-profiles increment composes unchanged.
Migration: the three gates convert, their `config.lua` registrations and profile env vars delete,
and `prova capabilities` stops listing pseudo-capabilities. The switch is one half of a dual pair,
and its complement already ships: tags + the `!` grammar (every selector axis, plus `[run] tags =
["!…"]` as the baked form) give **on-unless-excluded** — right for narrowing what legitimately
belongs to the default run (a flaky class quarantined for a week, a CI shard). Switches give
**off-unless-thrown** — right for classes that must never fire unasked. The design should present
them as the two postures of one membership model, and choosing between them is part of authoring
a class: "would a forgotten manifest edit running this by accident be a bug?" — if yes, it is a
switch, not a tag. **Membership doctrine (the drift concern):** a thrown switch AUTHORIZES a
class, it never widens scope — profiles keep selecting positively (`proofs`/`tags`), so a proof
added later cannot creep into `prova run ut`, and the bare run stays the total catch-all of
everything unswitch'd, so an unclassified addition always runs somewhere. The residual hole —
a switched class no profile throws, or a profile throwing a switch nobody declares — is an
alignment invariant in the `lane_surface_parity` mold: a unit test iterating declared switches ↔
profile `switches` lists, adopted into the account by the ut leg. **One primitive, standard
doors — not two mechanisms:** the switch is the authorization bit; `prova -s ut` and a profile's
`switches = ["ut"]` are its CLI and baked doors, the same shape as `--heed` vs `heed_reminders`.
The invocations differ by the ratified strictness split, not by mechanism: `prova run ut` is the
CONTRACT (exactly the profile's positive scope, its guarantees), `prova -s ut` is the COURTESY
WIDENED (the bare catch-all plus one class authorized). The CLI door is severable — it earns its
place only for multi-class sweeps (`-s ut -s soak`; profiles run one at a time), classes too
small for a profile, and ad-hoc iteration on one heavy test; if those never materialize, drop it.
**Open sub-decision:** does positively naming a switched test throw its switch implicitly? Exact
`--node` should (deselecting a test the caller named precisely is the swallowed-selector
dishonesty the reminders lane just killed); fuzzy `-k`/`--tags` must not (a grazing keyword must
never conduct a workspace compile by accident). Recorded 2026-08-09.

<!-- claim: runner-is-the-subject-not-the-conductor -->
**`[runner]` names the binary UNDER TEST; nothing re-execs — the binary you invoke conducts.**
The section's first life was a re-exec trampoline ("whichever prova was invoked, the one that
judges is the one the manifest names"), and it earned its retirement empirically: every
invocation paid a provision the verb rarely needed — a ledger read (`prova owed`) sat behind a
cargo build, and an MCP handshake with a 30s client budget died behind one while the
freshly-hopped server came up speaking into an abandoned pipe. The reframe: the trampoline's
whole purpose was TESTING, so testing is the only thing that pays for it. A **run** provisions
the declared subject just in time (`build`, skipped while `sources` are older than the LATER of
the provision stamp and the bin's own mtime — a direct `cargo build` of the subject IS a
provision; the stamp lives in the target dir the bin is built into, following `CARGO_TARGET_DIR`
as the bin does, so a build into one never vouches for the binary in another; a bin that isn't
there is built; `--reprovision` forces; failure is a loud exit 2 and nothing judges) and injects it as
`prova.bin`, so nested proofs judge this tree's build. **Everything else** — query verbs,
the `prova mcp` handshake and its query tools, the tool in your hand — answers as the binary you
invoked, immediately; a human refreshes their own tools deliberately (`cargo xtask install`). An
MCP `run` is a run: it provisions exactly as the CLI's does, because a server outlives every edit
and would otherwise judge whatever `bin` the last CLI run left behind (field report 2026-09-18: a
just-fixed proof reported red with the pre-fix message, from a server that had never rebuilt), and
a failed provision comes back as a refusal carrying the build to reproduce, since the server's
stderr never reaches its client. The build reads no stdin and writes its stdout to stderr: a
run's stdout carries the report, and inside the server both streams ARE the JSON-RPC channel. Identity holds where it matters:
`binary_identity_test` guarantees nested runs and the suite AGREE on the subject, and the
subject is the tree's build whenever a run conducted it. A `prova.bin` child never re-provisions
(the depth guard inherits; empty-counts-as-unset re-arms a sandbox), and a declared-but-
unreadable `bin` is loud — a typo must never put the conductor in the subject's seat. The
provision is itself a build-tool invocation, so it holds the package locks the manifest
declares (`locks = ["cargo"]`, blocking-exclusive for the build's duration) — it can never
race a conduct holding `writes("cargo")` in another instance, and external tools join the
same rule by flocking the same file (the lock file is the contract — `prova learn locks`). The
consumer form (`runner = ">= 0.18"`, a version gate with auto-fetch) remains open — it wants
the registry's release channel.

<!-- backlog: subject-provisions-at-first-read recorded=2026-08-11 -->
**The subject should provision at first `prova.bin` READ, not at run start.** The subject model
made runs the only payers; the minimal form makes the *reaching proof* the only payer: a
selected proof that never touches `prova.bin` bears zero build cost, so "run this one proof"
costs exactly that proof — the granular-efficiency half of the platform sketch, applied to the
subject itself (`prova -k one_pure_proof` after an engine edit should not compile the engine).
Wants design, not just plumbing: the read is a Lua field access, so laziness is an `__index`
seam feeding a CLI-provided provisioner; concurrent first-reads under `-j` must single-flight;
and the provision itself must take the package's `cargo` lock — a lazy build racing a proof
that holds `writes("cargo")` would violate the exact house rule the locks exist to enforce.
Until it lands, a run's up-front provision is the honest over-approximation.

<!-- claim: switches-are-discoverable -->
**A switched class can never become a hidden test population.** Three sightlines, one per way of
looking: every bare run's tally carries the switched-off line (the classes are SEEN on the
default CI leg, every time); the tests lane lists switched tests as declared members (a run holds
them back, the medium still owns them); and `prova switches` answers the ledger question the
other two cannot — every declared class, how many leaves it gates, and **who throws it** —
`[run]`, the profiles that list it, or nobody, in which case the row says ad-hoc only (`-s`).
Orphanhood is surfaced, never forbidden: an ad-hoc-only class is a legitimate posture (`soak`),
but it must be a visible fact an agent and a reviewer can read, not an accident discovered when
someone finally asks why a gate never ran.

<!-- claim: spec-sources-are-queryable -->
**A package's spec sources must be answerable to whoever has to write one, and say which are
writable.** `[[specs.source]]` decides where prose obligations live, and `scan_roots()` is read all
over the CLI and MCP — but nothing *reports* it: `prova learn project` tells an agent where a new
proof, package, topology and local package go, and never where a new claim or backlog item goes;
the manifest table above does not list `[specs]` at all. So the one question that must be answered
before capturing an obligation — "where may I write it?" — is answerable only by opening
`prova.toml`, which is exactly the guess-the-file failure
`docs/design/mcp-mode.md#backlog-capture-is-a-taught-procedure` describes. Writability is the second
half and is not cosmetic: today every source is a local `directory`, read/write by construction (it
is what lets `prova backlog promote` rewrite an anchor in place), but `docs/plans/spec-sources.md`
holds room for `jira`/`github` sources, and an agent that writes an anchor into a read-only source
has captured nothing. Surface both — the sources, and which accept a write — on the discovery rail
that already exists (`learn project`'s "Where new things go"), not as a new verb. Recorded
2026-08-08.

## Worked example

```toml
[run]
proofs   = ["proofs"]           # every proofs/ dir below the root
config   = ".prova/config.lua"  # companion tucked into the nook
jobs     = 4
junit    = "target/prova.xml"

[run.env]
LOG = "info"

[profiles.ci]
jobs     = 8
must_run = ["docker", "dotnet >= 9"]   # CI guarantees these: unmet → FAIL, never skip
[profiles.ci.env]
CI = "true"

[dependencies]
postgres = "prova-rs/prova-postgres@main"

[suites.grpc]
paths = ["services/grpc"]
setup = "services/grpc/suite.lua"

[topologies]
stack = { package = "compose", topology = "stack", options = { file = "docker-compose.yml" } }
```

<!-- claim: empty-resolution-is-an-error -->
An empty resolution (no `proofs` matches and no `[suites]`) is an error, not a silent green run
— as is a `--profile` name that doesn't exist, or a selection that matches nothing (see
`--allow-empty`).

<!-- claim: missing-spec-source-is-red recorded=2026-12-17 -->
A declared `[[specs.source]]` path that does not exist is red, never "no claims declared":
`attest` and `specs` refuse naming it, and `owed` lists it as MALFORMED with the rest of its account.
A repository that loses its docs must not pass the gate that reads them.

<!-- claim: unread-scheme-backs-nothing recorded=2026-12-17 -->
A `covers` address in a scheme prova does not read (`anything:x`; the external schemes are `jira`,
`junit`, `http`, `https` and `github`) names no claim, so it backs nothing: `specs backfill` lists its
proof UNBACKED, and `owed` lists the address DANGLING, naming the schemes prova reads.

## The package vocabulary, and the spellings it retired

Everything is a package: the project under proof, the libraries it depends on, the topologies
they advertise — one `prova.toml` shape, worn different ways. The manifest says it in four
places: `[package]` is the package declaring itself, `[dependencies]` the packages it consumes,
`[run] packages` the directory of its own local packages, and a `[topologies]` entry names the
`package` providing its factory.

<!-- claim: deprecated-spellings-teach -->
The `plugin` spellings those replaced — `[plugin]`, `[plugins]`, `plugin_root`, `plugin =` in a
`[topologies]` entry, and the `prova plugin`/`prova plugins` verbs — are deprecated, not dead:
each still works for one release and warns once per process naming its successor (the
`spec` → `promises` pattern), and all of them retire together at 1.0. The canonical spellings
warn nothing.

## Field reports (Substrate gate-integration run, 2026-08-11)

<!-- claim: lane-time-budgets recorded=2026-08-11 -->
**A lane can state its time budget, and the run goes red past it — even all-green.**
`budget = "30s"` on `[run]` or a profile prices that lane's composition: when the suite's
wall time exceeds it, the run fails naming the overage and teaching the cure (heavy legs sit
behind switches), so a conduct-carrying proof landing in the wrong lane is caught at
placement time, not discovered at usage time. A budget never inherits — `[run]`'s binds only
the bare run, a profile's only that profile — because the heavy lanes are exactly the ones a
bare-run budget must not leak onto. Suite wall time only: the subject provision is not the
lane's composition. `prova run --list` shows each lane's budget as a chip. (Field report
2026-08-11: five graduated proofs landed switchless in Substrate's default lane and the
seconds-fast inner loop silently became a 10-minute gate, caught only by a human noticing.
Composes with the graduation moment: the promises→proves flip is when a proof acquires its
conduct cost and must name its lane.)

<!-- claim: provision-refresh-respelling recorded=2026-08-12 -->
**The provision's distrust flag is `--reprovision`, never -U.** The provision stamp already
distinguishes a stale subject from a fresh one, so the flag exists only for the distrust case —
and that case names which thing is distrusted: `--reprovision` rebuilds the subject even when
fresh, while -U (now "refresh cached assets", registry.md#update-flag-means-cached-assets)
leaves a fresh provision untouched. A run under -U that also rebuilt the subject was paying a
build for a flag about caches.

<!-- claim: isolation recorded=2026-11-10 -->
**`[isolation]`: every process a proof spawns reaches the run's own roots, never the host's live
services.** `env` maps a variable to a value in which `{run}` names this run's own scratch directory
(made at run start, reaped with the run); Prova sets each one for every child, at the single point
`shell.run` and `shell.spawn` share, so a deputed `cargo nextest run`, a service and a one-off command
all start against fresh roots. A proof's own `env = { … }` still wins, so reaching the host is always
said by name. `unless` names a switch that, thrown for the run, turns isolation off (a live lane).

```toml
[isolation]
unless = "live"
[isolation.env]
ANEMNEZ_FABRIC_ROOT = "{run}/fabric"
```

Prova knows no product's variables: a project (or its standards package) names them. Without this,
on 2026-11-10 an agora test binary spawned by its own black-box proof dialled the host's installed
swarm and tried to re-write three real agents' leases; only the swarm's guard stopped it.

<!-- claim: a-run-leaves-nothing-running recorded=2026-12-12 -->
**`[isolation] leaves_nothing = true`: a run is red when a process it started still runs after its last
teardown.** A leftover holds a port, memory or a file-event stream that nobody owns, and a process group
of its own is enough to slip every group kill. The verdict is a leaf of the run's own, `run ⟶ leaves
nothing running`, said when it passes too, so a green run shows it was asked. Red, it names each process by
pid and command, and the command that started it. Prova waits up to 5 s for what is already ending, then
names what is left; it signals none. `unless` doesn't turn this off. A run over MCP isn't held to it, as it
is given none of `[isolation]`.

```toml
[isolation]
leaves_nothing = true
[isolation.may_outlive]
GradleDaemon = "the build's daemon, shared by every build on the host"
```

`may_outlive` excepts a process by words of its command line, each with why; one without a reason is
refused before anything runs. What an excepted process started is still named.

A process is the run's by any of three facts: the mark every child inherits in `PROVA_RUN_MARKS`, the
process group Prova made for its command, or its descent from one of those by the parent the kernel
recorded (macOS). What none of them finds: a process that cleared its environment, or on macOS one of
Apple's own programs (whose environment the kernel hides), that also left its group and whose parent ended
before the run did. A listing the host refuses is a red saying so, never "nothing"; that includes Windows,
where Prova can't read one yet. Off by default, since build daemons are meant to outlive a run.

### `[spawns]`

<!-- claim: spawns recorded=2026-12-24 -->
**`[spawns] programs = ["fabricd"]`: a run keeps which of those programs each proof file starts, in
`.prova/baselines/spawns.json`, and is red when what it saw differs from the committed file.** A reader that
must know what a proof starts, such as a standard counting the proofs that boot a daemon of their own, reads
the file at a checkout with no run of its own. The file is the run's own word, never a hand edit. The run
writes it, and its leaf `run ⟶ spawns as committed` is red until the file it wrote is committed. Red, the leaf
names each proof and program (`proofs/a.prova.lua starts fabricd`, `… no longer starts fabricd`, `… is no
longer a proof here`), and the fix.

```toml
[spawns]
programs = ["fabricd"]
```

```json
{ "schema": 1, "files": { "proofs/live/registry.prova.lua": ["fabricd"] } }
```

What counts as a start is any `shell.run` or `shell.spawn`: by an argv's first word, or a shell line's
first word past its assignments and an `env` or `exec` (another wrapper, `nice` or `timeout`, is read as the program, so a project that needs one seen starts it by argv). Each is kept by basename less `.exe`, never through the `horai` or `sh`
it runs inside. Only the listed names are kept, so the file never differs between hosts by their shells.
A proof that starts none of them has no row, so an empty record means "none", and an absent file means
"never recorded".

A file is judged only when the run answered for the whole of it: every leaf ran, and every one passed. A
file that a selection, a switch or reuse left partly unrun, or one holding a red or a skip, keeps its
committed row, since part of a proof says nothing about what the whole starts. A file whose live cases sit
behind a switch is therefore recorded by a run with that switch thrown. A `Scope.Suite` or `Scope.Run`
fixture's starts are kept under `fixture <name>`, never under whichever file asked for it first. A fixture is
judged once no file was left partly unrun. A run that names every proof file (no paths of its own and no
profile's) also judges each committed fixture row it never saw start a program, which then says `fixture
<name> no longer starts fabricd`. A narrower run keeps such a row, since it can't say the fixture is unneeded.

The record covers what a Lua proof starts itself, and no more. A program started by a program the proof
started is not seen, and that includes a daemon a Rust row boots under `cargo nextest`: the proof started
cargo. Neither is one a shell line starts after its first word: a project that needs such a program seen
starts it by argv. So a file with no row means "this proof file started none of them directly", never
"nothing here boots one". A reader counting the proofs that boot a daemon counts the Rust rows that do
some other way.
