# Project Layout & IDE Integration

How a prova package is laid out on disk, and how editor completion + type-checking "just work" for
test authors and package authors alike — with zero manual wiring.

## The insight this is built on

Lua is a *dependency* of a prova package, rarely its primary language. A test author drops a few
`*_test.lua` files into an otherwise-Rust/Go/TypeScript service repo and wants their editor to
understand `prova.test`, `t:expect`, and `require("postgres")` — without learning LuaLS, editing a
`.luarc.json`, or checking out the prova source. So prova owns that setup, and scales how invasive it
is to how much the package has opted in.

Two facts drive the whole design:

1. **LuaLS binds to the workspace root you open**, and reads a `.luarc.json` there. prova writes that
   pointer into the **home directory** — which is the package root an editor attaches to.
2. **`---@meta <name>` makes `require("<name>")` resolve by module name** — decoupled from the file's
   path. That's what lets a package cached under a ref-hashed directory still be found as
   `require("postgres")`.

## The "prova home"

**Home = the project ROOT — the directory an editor opens and where `proofs/` live — and it is the
base for everything.** Every manifest-relative key (`proofs`, `config`, `packages`) and every
generated artifact (`.luarc.json`, the `.prova/var/` state directory) resolves against it. A package
picks one of four manifest locations:

| Manifest location | Home (root) | Feel |
|---|---|---|
| `prova.toml` | the dir holding it | flat — zero nesting |
| `.prova.toml` | the dir holding it | flat, hidden — one manifest, out of sight |
| `prova/prova.toml` | the dir **above** `prova/` | visible nested — config tucked in `prova/` |
| `.prova/prova.toml` | the dir **above** `.prova/` | hidden nested — config tucked in `.prova/` |

The nested forms are how a package hides prova's own files — the manifest, `config.lua`, `packages/` —
inside a `prova/` or `.prova/` **nook**, while the ROOT stays the parent: where `proofs/` live in the
open, and where an editor attaches. So `config = ".prova/config.lua"` and `proofs = ["proofs"]` in a
`.prova/prova.toml` resolve to `<root>/.prova/config.lua` and (via discovery) `<root>/proofs` — both
relative to the root, never to the manifest's own directory. One base, one mental model, a layout an
agent reads off a single file. A package stays a **relocatable unit**: home is the root whether the
manifest sits flat at the root or tucked into a nook — the only difference is that `config`/
`packages` point *into* the nook for the nested form.

Discovery walks **up** from the current directory (like git finding `.git`), so `prova` runs from
anywhere inside a package — including from inside the nook itself. Two rules:

- **Exactly one of the four variants per directory.** Two in one directory is an ambiguous layout;
  prova refuses to guess. (Across *different* levels is fine — see nested packages below.)
- **The nearest manifest wins, and a deeper one is its own package.** A `prova.toml` further down the
  tree is an independent package, not a child of an ancestor's — running from inside it resolves it,
  not the ancestor, and its `proofs/` are never swept into the ancestor's discovery.

The signal for "nested" is the manifest **filename**, not the directory name alone: only a *bare*
`prova.toml` inside a directory named `prova`/`.prova` is nested (which reserves those two directory
names for that role, and makes discovery from inside the nook resolve the same root as discovery from
outside it). A hidden `.prova.toml` is a flat file whatever its directory is called, so it never
hoists — the escape hatch is exact: to root a *flat* package in a directory literally named
`prova`/`.prova`, use `.prova.toml`. The one on-disk ambiguity — a bare `prova.toml` in such a
directory — is decided by the reservation, deterministically, wherever you run prova from.

Because the root *is* the editor-attach point, `.luarc.json` needs no special-casing: it goes at home,
the same directory everything else resolves against. `prova ide setup` writes it at the discovered
home, so running it at the top wires the top and running it in a nested package wires that package. A
package with no setup of its own inherits the nearest ancestor's `.luarc.json` (LuaLS walks up);
running setup there drops a more-specific one that LuaLS then prefers — self-correcting exactly when
someone asks.

A typical hidden-flat layout (what prova itself uses):

```
myproject/
├── .prova.toml          ← the manifest — home IS the root
├── .luarc.json          ← the editor pointer, at the root LuaLS binds to
├── proofs/              ← visible tests (proofs = ["proofs"], the default)
└── .prova/              ← just a nook for config + packages the manifest points into
    ├── config.lua       #   config = ".prova/config.lua"
    ├── packages/         #   packages = ".prova/packages"
    └── var/             ← generated state; self-ignoring, never tracked
```

### Generated state: `.prova/var/`

<!-- claim: state-dir-self-owning -->
**Prova writes generated state only into a directory it owns, and that directory ignores itself.** All
variable state — the `--last-failed` record, held-topology run-state from `up`/`start`, and whatever
gets added later — lives under `<home>/.prova/var/`, created on the first state **write** with a
`.gitignore` of `*` inside it. A failing run therefore leaves nothing in the tracked tree to
accidentally commit, and no ignore entry for anyone to hand-maintain.

Note where the ignore file sits: **inside `var/`, not at `.prova/` level.** That is what lets `.prova/`
keep holding *tracked* content (the manifest, `config.lua`, `packages/`) — an ignore one level up would
hide the very files a nested-layout package commits. Two properties follow:

- **`.prova/` exists in every package; the only variable is whether it holds tracked content.** The
  flat layouts get a `.prova/` containing only `var/`; the nested layouts get the manifest and config
  alongside it. That is a cleaner invariant than "does `.prova/` exist at all".
<!-- claim: state-self-ignore-composes -->
- **The self-ignore composes recursively, with no coordination.** Every package ignores its own state
  and nobody else's, at any nesting depth, because home resolution stops at the nearest manifest. A
  local package under `packages` that is run standalone gets its own `var/`; a parent run never
  creates one for it, because state is written against the *resolved* home and lazily at that. This is
  the property an "append to the root `.gitignore`" approach cannot have: at depth it would need to
  enumerate every nested package and maintain an entry per package.

#### `PROVA_GATE_TMPDIR` — a gate's scratch, where its host says

A gate host can keep its gates' scratch off a drive it must protect. The Studio's hermetic swarms flushed on
`/var/folders`, the live fabricd log's own drive (ergon:E/gate-tmpdir-on-aiml, D's ruling m/55563). The host names
a root in `PROVA_GATE_TMPDIR` (Herald's `[env]`). Each run then gets its own short dir inside the root, named
`prova-<pid hex>` so a socket path stays under macOS's 104 bytes, as `TMPDIR` for every child. The root must be on a
volume this host alone writes, and be prova's alone: a dead run's dir is reaped by its pid being gone on this host, so
another host's live run there would read as dead. Only `prova-` names are reaped. It is a host's fact, never a
project's, as `PROVA_VAR_DIR` is, so no manifest names it.

**A host's own file names it for every run.** An env reaches only the runs its setter starts: a gate's did, while a
session's hand run and `prova mcp` settled in `/var/folders`, where the same churn cost fseventsd 6.5 times the CPU it
cost on a no_log volume (MB14M3, 2026-12-28). So `scratch_root` in `$XDG_CONFIG_HOME/prova/host.toml`
(`~/.config/prova/host.toml`) names the root for a run whose env names none, with the same four rules below. The env
still wins. A run that settled hands its children `PROVA_GATE_TMPDIR_SETTLED`, the dir it settled, and a child with it
reads no file, so the root is still probed once. The file is schema 1 when it says none (rule 8): a key this build
doesn't know is a WARN on stderr, and a higher `schema` is refused by name, as host infra. The file's root is a standing
preference, unlike one an env names: where it isn't there (a laptop's external volume unplugged), the run says so once
and takes the default, and its children are told (`PROVA_GATE_TMPDIR_SETTLED=default`). A root that is there and can't
be written is still refused.

```toml
scratch_root = "/Volumes/AIML/prova/scratch"   # must already exist, on a volume this host alone writes
```

Four rules, proven in `proofs/hermeticity/gate_tmpdir_test.lua`:

1. **The root must already be there.** An unmounted volume's mount point is never created on the drive under it.
2. **Probed before anything runs.** A write and an fsync, with their own 10 s deadline. A root that isn't there or
   doesn't answer (an unmounted volume, or a TCC prompt stalling every open) ends the run as host infra (exit 2),
   naming the variable, the path and the fix. It never falls back to `/var/folders` silently.
3. **The run's dir is the run's own.** It is removed when the run ends. A killed run's dir is reaped by the next run
   on that root, by its pid being gone. The reap is never inside the probe's deadline: the probe only claims a dead
   run's dir, by renaming it to `prova-<its own pid hex>.reap-<n>`, and the claimed dirs are removed off the run's
   thread after the probe has answered. A run's end waits on that removal for at most 2 s, and what is left is the
   next run's, since its claimer's pid is gone by then. A claim is its claimer's while it lives, so two runs never
   remove the same dir (the Studio, 2026-12-23: one dead run's 29,142 files took the probe's 10 s on 13 gates at
   load 40).
4. **Location only.** Durability rows still flush for real there, so their timings are that volume's. A cost model
   takes its numbers from the live measurement, never from gate rows.

#### `GIT_TEMPLATE_DIR` — a new repository takes no sample hooks

Every run hands its children a `GIT_TEMPLATE_DIR` that holds empty `hooks/` and `info/` directories and nothing else,
made under prova's cache dir (`$XDG_CACHE_HOME/prova/git-template`). A `git init` or `git clone` otherwise copies
git's own template into each new `.git`: about 18 paths, the sample hooks, `description` and `info/exclude`. fseventsd
keeps every distinct path it is told of, and a suite that makes a repository per case paid for them on each: 15% of the
new paths one sweep made on MB16 (2027-01-01). The two directories stay, so a suite that writes `.git/hooks/<name>`
without making the directory still works. A caller's own `GIT_TEMPLATE_DIR`, empty included, is left as it is. The
variable outranks `init.templateDir`, so a person's own template is not used under a run either; set
`GIT_TEMPLATE_DIR` to it to keep it. A template dir holding anything else is refused by that path, never used, since git
would copy it into every repository. That, or a cache that can't hold the template, is a WARN naming the path, and git
keeps its own. Proven in
`proofs/hermeticity/git_template_test.lua`.

#### `PROVA_VAR_DIR` — an escape hatch, not a preference

Some source trees cannot be written to at all: read-only checkouts, Nix and Bazel sandboxes. For those,
`PROVA_VAR_DIR` relocates state wholesale. It is deliberately **env-only** — no manifest key (that is
project shape, gets committed, and would drift into a per-project preference) and no CLI flag (that
invites casual use). It is not advertised in the `learn` topics for the same reason.

<!-- claim: var-dir-escape-hatch-rules -->
Prova's pitch is reliable, consistent runs — no "works on my machine". An environment knob is in
tension with that, so the hatch is fenced by four rules, each of them proven in
`proofs/layout/state_dir_test.lua`:

1. **Location only, never behavior.** State here is never an input to a test outcome, so relocating it
   cannot change a result — pinned as an equality assertion on the reported tally, with and without
   the override. The announcement goes to stderr so `--format json`/`tap` stdout is byte-identical too.
2. **Absolute paths only.** A relative override resolves against the current directory, and prova runs
   from anywhere inside a package — so one setting would scatter state across directories depending on
   where you invoked it. That is exactly the inconsistency the hatch must not introduce, so it is a
   hard error, not a warning. Validated up front on *every* invocation, so a misconfigured hatch fails
   the same way whether or not that command would have recorded anything.
3. **Never invisible.** An active override announces itself on stderr. A silent relocation is how
   unexplainable machine differences are born; if state moved, the run says so.
4. **It names a state ROOT, not a state directory.** Each package gets a subdirectory keyed by its
   canonical home path. Without that keying, one shared cache volume across a monorepo — or across
   several jj workspaces sharing a store but not a working copy — would have each package's record
   silently clobber the last, a worse failure than the churn the default fixes.

The nested form (`.prova/prova.toml`) is the same picture with the manifest moved into the nook — the
root, and `proofs/` at it, are unchanged:

```
myproject/                ← still the home (root)
├── .luarc.json          ← still here, at the root
├── proofs/              ← still here, discovered from the root
└── .prova/
    ├── prova.toml       ← the manifest now lives in the nook
    ├── config.lua       #   config = ".prova/config.lua"
    └── packages/         #   packages = ".prova/packages"
```

Nothing else is generated inside the package. `.luarc.json` names its annotation sources directly:

```json
"workspace.library": [
  "~/.local/share/prova/lua/annotations",                     // core stubs: ONE stable dir, .version-stamped
  "~/.cache/prova/packages/…prova-postgres/tag-main/library"   // the checkout itself
]
```

```
~/.local/share/prova/
└── lua/annotations/                 ← core stubs: one STABLE dir shared by every project; a
    ├── prova.lua                      `.version` stamp refreshes contents on upgrade, so the
    ├── modules.lua                    `.luarc.json` entry is written once and never churns
    └── .version
~/.cache/prova/
└── packages/<url>/<ref>/library/     ← the package checkout, fetched once, shared by all projects
```

## No per-project state outside the project

This is the load-bearing property. Look at what a project's annotations consist of: core stubs that
are byte-identical for a given prova version, and package stubs that live in checkouts shared by every
project using them. **The only project-specific fact is *which* packages are used — and `prova.toml`
already records that, inside the repo.**

So prova stores nothing per-project outside the project. Both cache directories are keyed by things
that aren't projects (a version, a package ref), and both are bounded accordingly: by how many prova
versions you've installed, and by how many distinct package refs you've fetched — never by how many
projects you have.

That kills an entire class of problem rather than managing it. An earlier iteration bundled each
project's selection into a per-project "view" directory in the cache. It bought nothing — every
element in it was already shared — but the moment a cache directory is keyed by a project, the cache
knows something the project doesn't, and you need a back-pointer plus a garbage collector to notice
when that project disappears. Referencing shared paths directly means **nothing can be orphaned, so
there is nothing to collect**: no marker file, no GC pass, no slug, no eviction policy.

Two consequences worth stating:

- **A repo carries no generated annotation files at all.** The only project-local artifact is
  `.luarc.json`. It holds machine-local absolute paths, so it isn't shareable and shouldn't be
  committed — `prova init` says so once and leaves the `.gitignore` decision to the user. prova never
  edits a user's `.gitignore`.
- **Package stubs are referenced, not copied.** Editing a package's `library/` is visible to the editor
  immediately, with no re-sync step.

### The cost: the entry list tracks the package set

The direct list isn't free. Because the entries *are* the package set, adding or removing a package
changes the list — so `.luarc.json` has to be rewritten, where the old design could leave a single
stable pointer alone forever. prova handles that per ownership:

| Situation | Behavior |
|---|---|
| prova wrote the file (it carries exactly prova's three keys) | Rewritten each run — always current |
| `manage = "always"` | Merged each run: stale prova-managed entries swept, current ones added |
| `manage = "auto"` + a user-owned file | Left alone; prints the `prova init` hint when entries are missing |

Ownership is decided by exact key-set match, which errs toward "not ours": add a single setting of
your own and prova treats the file as yours from then on. The sweep only reclaims entries under
prova's own cache roots — a package resolved from a **local path** is indistinguishable from a
hand-added entry, so dropping one leaves its (still valid) path in the list for the user to remove.
That asymmetry is deliberate: leaving a stale entry is a much cheaper mistake than deleting one the
user added.

### Why absolute paths, not `${env:HOME}`

LuaLS does expand a few placeholders server-side (`${env:NAME}`, `${workspaceFolder}`, `${3rd}`,
`${addons}`), so a relocatable pointer is technically possible. prova emits absolute paths anyway:
`.luarc.json` is generated per-machine and never committed, so portability buys nothing, while an
unset variable or an unrecognized placeholder expands to empty **silently** — a library path that
doesn't exist and completions that quietly stop working. A path computed from the resolved layout is
correct by construction, including under `XDG_CACHE_HOME`. Drift is handled by regeneration: every
manifest-backed run refreshes the stubs and re-checks the pointer.

## The `.luarc.json` pointer — a graceful-degradation ladder

Only the pointer is gated (the core stubs are always installed). The gate keys on how much the
package has opted into prova:

| Situation | Behavior |
|---|---|
| **No manifest** (ad-hoc `prova foo_test.lua`) | Polite: no `.luarc.json`, nothing dropped in cwd. |
| **Manifest, no `[luals]`** | `auto` (below). |
| **`[luals] manage = "…"`** | Obey exactly. |

`[luals] manage` values:

- **`auto`** (default) — create `.luarc.json` when absent; refresh it when prova wrote it; when the
  *user* owns one, leave it and print a one-line hint to run `prova init`. This auto-detects project
  type: a non-Lua project (Lua present only for prova) has no `.luarc.json`, so prova sets it up and
  keeps it current; a Lua-native project already owns one, so prova stays a polite guest.
- **`always`** — create, or non-destructively reconcile our entries into an existing file: stale
  prova-managed entries swept, current ones added, `runtime.version` set only if unset. Never touches
  the user's other LuaLS settings or their own library entries; a non-JSON (commented) existing file
  is an error with a hint, never a corruption.
- **`never`** — never touch `.luarc.json`. The core stubs are still installed; the user wires the
  pointer themselves.

## `prova init`

Renders a catalog archetype into the current directory, then wires IDE support as a finishing step.
The archetype (not a flag) owns the layout — where `prova.toml` lands, what the proof dir is named —
so `prova init <key>` scaffolds whatever that entry produces; `--no-ide` (alias `--no-luals`) skips
the wiring. The catalog is prova's built-ins `project` and `package` plus `[init.*]` from `~/.config/prova/config.toml`;
`prova init` with no key picks from it interactively, `prova init --list` prints it. It refuses to run
if any manifest location already exists — it never clobbers an existing layout — unless the entry
declares `in_package = "allow"` (the built-in `package` entry does: it scaffolds a local package INTO
an existing package). For in-package renders, prova injects package state at lowest precedence: the
answers `prova_package_root` (relative to cwd) and `prova_plugin_root` (from `[run] packages`),
plus the switch `prova:in-package`. Automation renders headlessly — `prova init <key> --headless
-a k=v … --defaults` — where an unanswered, undefaulted prompt is an ERROR, never a hang; answer
precedence is CLI `--answer` > the entry's baked answers > prompt (or archetype default with
`--defaults`). IDE wiring itself is also available on its own as `prova ide setup` (see above).

## The package side

A package ships a **`library/<name>.lua`** file — a `---@meta <name>` stub declaring
`<name>.container(ctx, opts)`, the resource shape, and the client's methods. It's the consumer-facing
contract, separate from the implementation (mirroring how prova's own core stubs are separate from
the Rust engine). The package archetype generates it from the same prompts that generate the client,
so every package is IDE-ready by construction; `prova package lint` warns (non-fatally) when a package
ships without one.

A package author gets IDE support for their *own* source the same way a consumer does: running the
package's self-test (`prova` against its `prova.toml`) writes a `.luarc.json` listing the core stubs
plus the package's own `library/`. Only `.luarc.json` lands in the repo (and should be gitignored); the
shipped `library/<name>.lua` is committed.

## The end-to-end "just works" flow

```
# In any project:
prova init                                   # (or just run prova with a hand-written prova.toml)

# prova.toml:
[dependencies]
postgres = "prova-rs/prova-postgres@v0.2.0"

prova                                        # fetches the package, syncs its stub, runs tests
```

Open the package in any LuaLS-backed editor, and `require("postgres")` completes — `pg.client:
query_value(...)` is typed, wrong argument counts are flagged. The test author did nothing but
declare the package.
