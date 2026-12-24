---@meta
--- Prova — LuaLS annotations for the test/fixture DSL.
---
--- This file is authoritative for the authoring surface: it drives editor completion,
--- hover, and type-checking (lua-language-server). It is a `---@meta` stub — no runtime
--- behavior lives here. Ship it in the data dir alongside archetect's own annotations so
--- editors resolve `require("prova")` against it.

------------------------------------------------------------------------------------------
-- Contexts
------------------------------------------------------------------------------------------

---Base context passed to fixture factories.
---@class prova.Context
---@field network? prova.Network   # the topology's managed network — non-nil ONLY inside a `prova.topology` factory; resources provisioned there via `prova.containerized` auto-join it, aliased by name. Nil in ordinary fixtures and test bodies.
local Context = {}

---Instantiate or fetch a fixture value. Lazy: the fixture is built on first use and then
---cached for its scope. Fixture-to-fixture dependencies use this too.
---
---Prefer passing the **handle** returned by `prova.fixture` — the fixture's value type
---then flows through to the call site (full completion + type-checking). Passing a bare
---string name also works (cross-file lookup) but yields an untyped `any`.
---@generic T
---@param fixture prova.Fixture<T>   # handle from prova.fixture — type flows through
---@return T
---@overload fun(self: prova.Context, name: string): any
function Context:use(fixture) end

---Register a teardown callback for the current scope. Callbacks run LIFO when the scope
---ends; a fixture's deferrals run before those of any fixture it depended on.
---@param fn fun()
function Context:defer(fn) end

---When a test inside this context's scope fails, call fn(t) with that test's context, before its
---teardown, so what fn attaches or logs lands on the failing test. A fixture registers it once, and
---each failing test that used the fixture gets it. Handlers run innermost scope first, sharing one budget:
---the smaller of 60 s and what is left of the test's bound. One that raises or is cut off is said on the
---test's log, never changing the verdict. A run-scoped fixture is refused, as for `defer`.
---@param fn fun(t: prova.TestContext)
function Context:on_failure(fn) end

---Copy text, or the file at `{ path = p }`, into this run's attachment directory now, and report it
---beside the test's verdict: in the record, under the console's failure, as a JSON `attachment` event,
---and as `[[ATTACHMENT|file]]` in the JUnit case's `<system-out>`. Keeps at most the last 10 MiB; past
---the run's 256 MiB for attachments it is dropped, said on the test's log, and nil is returned.
---@param name string
---@param what string|{path: string}
---@return string|nil path  # the copy's path, or nil when the run's cap dropped it
function Context:attach(name, what) end

---Tie a resource's lifecycle to the current scope: on teardown, call its `stop()` (containers,
---processes) or `close()` (connections). Returns the resource, so it composes inline:
---`local pg = ctx:manage(docker.run{...})`. Sugar over `defer` — use `defer` for custom teardown.
---@generic T
---@param resource T
---@return T
function Context:manage(resource) end

---This scope's scratch directory, addressed by name. `ctx:tempdir()` is the unnamed one;
---`ctx:tempdir("plugin")` is a second, `ctx:tempdir("consumer")` a third. Same name, same
---directory, every time — so a write and a later read always meet. All of them are removed when
---the scope ends, and the name appears in the directory's own path, so a failed run's scratch tree
---says which is which. The returned path is absolute and `/`-normalized on every OS (no `\`, no
---`\\?\` prefix).
---
---A Unix socket's path may be 103 bytes at most, and a run's temp directory can use most of them. Where a program
---will bind a socket in the directory, say the longest one: `ctx:tempdir("node", { socket = "run/app.sock" })`. The
---directory is then one that path fits under: the run's own when it does, else one under `/tmp`, said once on the
---test's record and removed all the same.
---@param name? string|{ socket?: string }  # which directory; omitted is this scope's default one
---@param opts? { socket?: string }  # socket: the longest socket path that will be made under it
---@return string path
function Context:tempdir(name, opts) end

---Write a line to stderr and keep it on the current test's record. A test's lines, in order, are sent as one `log`
---event (`{type, path, lines}`) just before its `node_finished`, and are its JUnit case's `<system-out>`. A
---fixture's lines land on the test whose request built it. Reported lines are redacted, and bounded: the first and
---last 100 are kept, with how many were left out, and a line is cut at 2000 characters.
---@param msg string
function Context:log(msg) end

---Context passed to test bodies. Extends `prova.Context` with assertions and control flow.
---@class prova.TestContext : prova.Context
---@field name string                              # resolved test name
---@field case table|nil                           # current case (parametrized tests)
local TestContext = {}

---Start a fluent assertion. The optional `label` is used in the failure message, so a failed
---check reads e.g. "order id: expected truthy, got nil" instead of pointing at an anonymous
---value.
---@param subject any
---@param label? string
---@return prova.Matcher
function TestContext:expect(subject, label) end

---Soft assertions: collect every failure inside `body` before failing the test. Reports all
---failures, not just the first.
---@param body fun()
function TestContext:expect_all(body) end

---Skip the current test at runtime with a reason.
---@param reason string
function TestContext:skip(reason) end

---Report an advisory measure that moved: `family` went from `was` to `now`. It returns, and it
---changes no verdict and no tally, so a test may advise several families and then pass or skip
---as before. Each is sent as an `advice` event (`{type, path, family, was, now}`) just before the
---test's `node_finished`, so a reader (a gate, a bot) acts on it by kind, never by a skip's words.
---For a census ruled advisory: say what grew here, then skip with the human sentence.
---@param entry { family: string, was: integer, now: integer }
function TestContext:advise(entry) end

------------------------------------------------------------------------------------------
-- Fixtures
------------------------------------------------------------------------------------------

---A fixture handle returned by `prova.fixture`. Generic over the fixture's value type `T`,
---so `ctx:use(handle)` recovers `T` at the call site. Treat it as opaque — pass it to
---`use`, don't inspect it.
---@class prova.Fixture<T>

------------------------------------------------------------------------------------------
-- Matchers
------------------------------------------------------------------------------------------

---Fluent assertion matcher returned by `expect(subject)`. Matchers validate the subject's
---type at call time, so filesystem/shell/http subjects get domain-specific checks.
---@class prova.Matcher
local Matcher = {}

---Return a negated matcher: `expect(x):never():contains("secret")`.
---@return prova.Matcher
function Matcher:never() end

--- Deep structural equality (recurses into tables).
---@param x any
function Matcher:equals(x) end
--- Alias for `equals` (deep structural equality).
---@param x any
function Matcher:eq(x) end
--- Identity: the *same* table/function/userdata (by reference), or an equal primitive (`rawequal`).
--- Use over `equals` when you mean "the same object" — including tables with function fields that
--- deep-equals cannot compare.
---@param x any
function Matcher:is(x) end
--- Passes for anything except `false`/`nil` — Lua truthiness, so `0` and `""` PASS.
function Matcher:is_truthy() end
--- Passes for `false` or `nil` only — `0` and `""` are truthy in Lua and FAIL here.
function Matcher:is_falsy() end
--- Strictly the boolean `true` (not merely truthy).
function Matcher:is_true() end
--- Strictly the boolean `false` (not merely falsy — `nil` fails).
function Matcher:is_false() end
--- The subject is `nil`.
function Matcher:is_nil() end
---Substring (strings) or membership (tables).
---@param x any
function Matcher:contains(x) end
---A **string** is a Lua pattern the string subject must match (`string.find`). A **table** is a
---structural SUBSET the subject must contain: every key in the shape exists in the subject and matches
---recursively (a nested table is a subset again, an array same-index); extra subject keys are ignored.
---A mismatch names its path: `does not match shape — b.c: expected 3, got 2`.
---`t:expect(resp.json()):matches{ status = "ok", items = { { id = 1 } } }`
---@param pattern string|table
function Matcher:matches(pattern) end
--- `#subject == n` — a string's byte length or a sequence's element count.
---@param n integer
function Matcher:has_length(n) end
--- The subject equals one of `options` (deep equality).
---@param options any[]
function Matcher:is_one_of(options) end
--- Numeric `subject > n`.
---@param n number
function Matcher:gt(n) end
--- Numeric `subject >= n`.
---@param n number
function Matcher:gte(n) end
--- Numeric `subject < n`.
---@param n number
function Matcher:lt(n) end
--- Numeric `subject <= n`.
---@param n number
function Matcher:lte(n) end
--- Present, for whatever the subject IS. A path string or a handle carrying `path` is resolved
--- against the FILESYSTEM (the path exists, file or directory); anything else — a table, number,
--- boolean — passes when it is simply non-nil.
---
--- The string case is deliberate: asserting a file is there is this matcher's load-bearing use, so
--- `expect("some value"):exists()` asks the filesystem and fails. For a string's presence, use
--- `never():is_nil()`.
function Matcher:exists() end
--- The path exists and is a regular file.
function Matcher:is_file() end
--- The path exists and is a directory.
function Matcher:is_dir() end
--- Empty for whatever the subject is: a string with no bytes, a table with no entries, or a path
--- with no children (a directory with no entries, a file of zero bytes).
function Matcher:is_empty() end
--- Assert a rendered tree (a tree/dir handle, or a path string) has no leftover template markers —
--- no `{{`, `{%`, or `{#` in any file's contents or path segments. GitHub Actions `${{ … }}`
--- expressions are excluded. The signature archetype check.
function Matcher:is_fully_rendered() end
---Compare the subject against a stored `.snap` file colocated with the test
---(`snapshots/<file>__<key>.snap`). Pass `prova --update-snapshots` (`-u`) to (re)write it; a
---mismatch fails with a line diff, a missing snapshot writes a reviewable `.snap.new`.
---
---The subject may be a **string** (compared as-is) or a **path handle** — any table with a `path`
---field, e.g. `archetect.render` output or `out:file(rel)`. For a path handle, `level` selects how
---much is captured: `"layout"` (sorted relative paths — the render's shape; the default for a
---directory) or `"content"` (paths + each file's bytes). Keep `content` snapshots narrow.
---@param opts? string|{ name?: string, level?: "layout"|"content" }  # a name, or options
function Matcher:matches_snapshot(opts) end

------------------------------------------------------------------------------------------
-- Registration API
------------------------------------------------------------------------------------------

--- A fixture's options. Scope is a `Scope` value, not an option. (Parametrized fixtures were
--- considered and deliberately dropped — parametrization stays explicit: `test_each` for
--- data-driven tests, separate suites for divergent variants, profiles for env.)
---@class prova.FixtureOpts
---@field identity? prova.ConductIdentity  # `Scope.Run` only: two fixtures with the same identity are ONE conduct

--- What a run-scoped conduct IS, so two differently-named fixtures asking the same question share
--- one execution: the command it runs and the files its answer depends on (`fs.digest` keys it).
---@class prova.ConductIdentity
---@field command string                 # the conduct's command line — the question it answers
---@field inputs string[]                # package-relative paths or globs whose contents change the answer

--- An opaque, typed resource reference from `prova.writes`/`prova.reads`/`prova.port`.
--- Prefer these constructors over magic-format strings like `"port:8080"` — the prefix in a
--- bare string is a convention you can typo silently; a constructor cannot be.
---@class prova.ResourceRef
--- What a `resources` list accepts: a typed ref, or a bare string token for ad-hoc names.
--- Bare strings are exclusive (a writer) by default; wrap with `prova.reads` for a concurrent reader.
---@alias prova.Resource prova.ResourceRef|string

--- A capability a unit requires to run. Missing capability → the unit is SKIPPED (with a
--- reason), never failed. A closed, validated set (plugins may register more); a typo like
--- `"dcoker"` is rejected at collection time rather than silently ignored.
--- A capability expression: a name, optionally with a semver constraint.
---
---   "docker"            -- the daemon answers, and runs LINUX containers
---   "dotnet >= 9"       -- present AND new enough; SDK 8 skips instead of dying at build time
---   "node ^20"          -- any semver operator; whitespace is not significant
---   "git >= 1.0, < 3.0" -- ranges work
---   "unix" / "windows"  -- platform predicates (no version: `cfg!` has no number)
---
--- Unknown names fall through to a binary-on-PATH probe, so `requires = { "kubectl" }` needs no
--- registration. A version is probed from the tool itself (`--version`; docker reports its SERVER
--- version, which is the thing a suite depends on) and padded to three components.
---
--- Unmet → the unit SKIPS, with a reason that says which of the three things went wrong: absent,
--- too old, or a malformed expression (that one is an error — a constraint that can never parse
--- would skip forever and read as green). The same expression grammar is what a profile's
--- `must_run` takes in prova.toml, where an unmet one FAILS instead: one vocabulary, two directions.
---@alias prova.Capability "docker"|"network"|"git"|"github"|"unix"|"windows"|string

--- A handle to any schedulable unit — a `test`, `flow`, or `group`. Pass to `depends_on`.
--- Units with no edge between them are mutually isolated and may run in parallel.
---@alias prova.Unit prova.Test|prova.Flow|prova.Group

--- A test handle returned by `prova.test`/`prova.test_each`. Pass to `depends_on`.
---@class prova.Test
--- A flow handle returned by `prova.flow`. One ordered scheduling unit.
---@class prova.Flow
--- A group handle returned by `prova.group`. One scheduling unit whose children run per the
--- group's independent strategy.
---@class prova.Group

--- Options shared by any schedulable unit (test/flow/group). These classes ARE the accepted set:
--- build.rs generates the runtime's closed option table from them, so a field missing here is an
--- option the runtime refuses.
---@class prova.UnitOpts
---@field tags? string[]                 # selection tags (select with `--tags a,b`; `!tag` excludes), free-form
---@field requires? prova.Capability[]   # skip (not fail) if a capability is unavailable
---@field depends_on? prova.Unit[]       # skip this unit if any upstream failed/was skipped
---@field locks? prova.ResourceRef[]     # locks held while running: `prova.writes`/`prova.reads`/`prova.port` — bound across every prova instance (`prova learn locks`)
---@field resources? prova.ResourceRef[] # DEPRECATED spelling of `locks`: still honored, with a warning; retires at 1.0
---@field serial? boolean                # never run concurrently with anything else in THIS run (a rule binding other instances is a lock)
---@field switch? string                 # an opt-in class: off unless a lane's `switches` or `-s` throws it
---@field timeout? string                # e.g. "30s" — the WALL-CLOCK bound (enforced per test and per flow step; on a group or flow, the default for each test and step under it)

---@class prova.TestOpts : prova.UnitOpts
---@field promises? string               # a proof authored AHEAD of its implementation; the value is the mandatory reason. Red reports PROMISED (CI green); green FAILS until it graduates to `proves` in the same commit (`prova learn promises`)
---@field proves? string                 # the kept promise's context — runtime-inert; a non-empty string; never together with `promises`
---@field covers? string|string[]        # the prose claims this proof discharges: "docs/design.md#claim-id" or a list of them, each optionally pinned "@<hash>" (`prova learn claims`)
---@field falsified_by? fun(t: prova.TestContext)  # a mutation the body must catch; applied only by `prova tests falsify`, which inverts the verdict (`prova learn falsify`)
---@field inputs? string[]               # package-relative paths or globs; `--reuse` carries a prior pass forward while they are byte-identical
---@field tools? string[]                # command lines whose stdout joins the reuse key ("rustc -vV"): the inputs that live outside the tree; one that fails or does not answer refuses reuse by name
---@field idle_timeout? string           # e.g. "60s" — the LIVENESS bound, spelled as `shell.run` spells it: fail only when a window passes with no sign of life (no assertion lands), never merely because the work is slow. Bounds death, never work — so it can be generous where a wall clock has to be a guess. Progress at test scope is ASSERTIONS (prova captures no test output), so a body doing real work without asserting looks wedged from here: that is why it is opt-in. Defaults ON under `prova tests falsify`, where a mutant that stops answering is the expected failure (`prova learn falsify`). On a group or flow, the default for each test and step under it; the nearest declaration wins.

---@class prova.FlowOpts : prova.UnitOpts
---@field promises? string               # an open flow — see prova.TestOpts.promises
---@field proves? string                 # a kept flow's context — see prova.TestOpts.proves

--- A group is the *independent* strategy: children are isolated, unordered, parallelizable. It
--- carries only the shared options; `promises`/`proves` are refused on a group (flag each test).
---@class prova.GroupOpts : prova.UnitOpts

--- The flow builder: the *sequence* strategy. Declares ordered steps that share the flow's
--- scope; later steps are skipped once an earlier one fails. Shared mutable state lives here
--- and only here — this is the sole capability that grants it.
---@class prova.FlowBuilder
local FlowBuilder = {}
--- Declare an ordered step. Steps run in declaration order on a single worker.
--- Fixtures are used *inside* a step via `t:use(...)`, like everywhere else — a flow-scoped fixture
--- is scope-cached, so `t:use(f)` returns the same instance across the flow's steps. (There is
--- deliberately no `flow:use` builder sugar; see docs/plans/phase1-ergonomics.md.)
---@param name string
---@param body fun(t: prova.TestContext)
function FlowBuilder:step(name, body) end

--- The group builder: the *independent* strategy. Declares child units (tests, flows, nested
--- groups) that are isolated and parallelizable. It deliberately exposes **no shared-state
--- mechanism** — cross-child built-up context is not representable here; use a `flow`.
---@class prova.GroupBuilder
local GroupBuilder = {}
--- Declare an independent test in this group.
---@overload fun(self: prova.GroupBuilder, name: string, factory: fun(t: prova.TestContext)): prova.Test
---@param name string
---@param opts prova.TestOpts
---@param factory fun(t: prova.TestContext)
---@return prova.Test
function GroupBuilder:test(name, opts, factory) end
--- Table-driven tests within this group: one test per case, names filled from `{placeholder}`s.
---@param name_template string
---@param cases table[]
---@param factory fun(t: prova.TestContext, case: table)
---@return prova.Test[]
function GroupBuilder:test_each(name_template, cases, factory) end
--- Declare a flow (ordered sequence) as a child unit of this group.
---@overload fun(self: prova.GroupBuilder, name: string, body: fun(flow: prova.FlowBuilder)): prova.Flow
---@param name string
---@param opts prova.FlowOpts
---@param body fun(flow: prova.FlowBuilder)
---@return prova.Flow
function GroupBuilder:flow(name, opts, body) end
--- Declare a nested group.
---@overload fun(self: prova.GroupBuilder, name: string, body: fun(g: prova.GroupBuilder)): prova.Group
---@param name string
---@param opts prova.GroupOpts
---@param body fun(g: prova.GroupBuilder)
---@return prova.Group
function GroupBuilder:group(name, opts, body) end
--- Label-only subgrouping for reporting (inherits strategy; no new scope).
---@param label string
---@param body fun(g: prova.GroupBuilder)
function GroupBuilder:describe(label, body) end

-- There are deliberately NO before_each/after_each/before_all/after_all hooks, on groups or
-- files. Setup that produces a value is a `prova.fixture` (lazy, cached, scope-torn-down);
-- teardown that belongs to a value is `ctx:manage`/`ctx:defer` (guaranteed, LIFO). Fixtures
-- hold setup and teardown together — that is the model.

--- The `prova` table is **injected as a global by the runtime** — no `require` needed, just
--- like the `fs`/`shell`/`http`/`archetect` modules. `require("prova")` is still supported
--- (and returns this same table) for anyone who prefers an explicit import.
---@class prova
---@field root string   # the PROJECT root — the ancestor dir the manifest was found under (the repo). Anchor repo paths here: `prova.root .. "/target/debug/app"`. Nil with no manifest.
---@field home string   # where `prova.toml` lives — the root, or its `prova/` / `.prova/` child. Anchor manifest-relative paths here. Nil with no manifest.
---@field ports string  # host port mode: "auto" | "fixed"
---@field bin string    # the prova binary running this suite. Drive prova recursively through it — `shell.run(prova.bin .. " --version")` — never a bare `prova`, which resolves through PATH and can be a different build than the one running you.
---@field selection prova.Selection  # the run's resolved selection axes, as data — a deputy's factory translates these to its framework's own filter (a deputy that ignores them conducts in full); every axis present, possibly empty.
--- Canonical access to every bundled module — always available as `prova.<name>` whether or not the
--- name is injected as an unqualified global (`[globals] inject`). Use these in shared library code
--- that cannot assume injection, or wherever the unqualified name is not in scope.
---@field fs prova.fs
---@field shell prova.shell
---@field net prova.net
---@field http prova.http
---@field docker prova.docker
---@field sqlite prova.sqlite
---@field grpc prova.grpc
---@field graphql prova.graphql
---@field json prova.json
---@field yaml prova.yaml
---@field toml prova.toml
---@field csv prova.csv
---@field base64 prova.base64
---@field hash prova.hash
---@field uuid prova.uuid
---@field url prova.url
---@field socket prova.socket
---@field terminal prova.terminal
---@field websocket prova.websocket
---@field path prova.path   # canonical-only by default: no ambient `path` global unless a package injects it
---@field str prova.str     # canonical-only by default: no ambient `str` global unless a package injects it
prova = {}

--- The API surface, as data — every function, method, and value shape as
--- `{ name, signature, summary, since, since_exact }`: `since` is the first release it shipped in,
--- and `since_exact` is false when that is only an upper bound. `filter` narrows by case-insensitive substring across name and
--- summary. Ask this instead of guessing: `prova.help("shell")`, `prova.help("ShellResult")`.
--- Parsed from these same stubs, so it cannot drift from what your editor completes.
---@param filter? string
---@return { name: string, signature: string, summary: string, since?: string, since_exact?: boolean }[]
function prova.help(filter) end

---Declare a fixture: a named factory producing a value, with scoped teardown and dependencies.
---`scope` is a `Scope` value (`Scope.Test`/`Scope.Flow`/`Scope.File`/`Scope.Suite`/`Scope.Run`);
---omit it for `Scope.Test`. Returns a typed handle; pass it to `ctx:use(handle)` so the value type
---flows through. `Scope.Run` values must be plain data (JSON-serializable): the one conduct crosses
---Lua states, so each reader gets its own copy and `ctx:defer` is unavailable in the factory.
---@generic T
---@overload fun(name: string, factory: fun(ctx: prova.Context): T): prova.Fixture<T>
---@param name string
---@param scope prova.ScopeRef
---@param factory fun(ctx: prova.Context): T
---@param opts? prova.FixtureOpts   # reserved for parametrization (not yet implemented)
---@return prova.Fixture<T>
function prova.fixture(name, scope, factory, opts) end

---Declare a **topology**: a named, verb-agnostic bundle of wired resources. It is a fixture (default
---`Scope.File` — provisioned once, shared across a file's tests) that is *also* addressable by name:
---`prova up <name>` and `prova start <name>` stand up the identical object outside any test, printing
---each resource's `url`. In test mode use it exactly like any fixture — `t:use(handle)`. One
---definition powers both your tests and your dev environment, so they cannot drift.
---@generic T
---@overload fun(name: string, factory: fun(ctx: prova.Context): T): prova.Fixture<T>
---@param name string
---@param scope prova.ScopeRef
---@param factory fun(ctx: prova.Context): T
---@return prova.Fixture<T>
function prova.topology(name, scope, factory) end

---The read-only view of the run's account a reminder condition receives — evaluated after the
---proofs complete, so "all proofs green" / "nothing owed" are one-line conditions. Carries NO
---reminder state: reminders cannot observe reminders.
---@class prova.ReminderAccount
---@field passed integer     # leaves that passed in this run
---@field failed integer     # leaves that failed in this run
---@field skipped integer    # leaves that skipped in this run
---@field promised integer   # open promises in this run (the `promised` count of the headline)
---@field owed integer       # the ledger's remainder, as `prova owed` counts it (promises + claims)

---@class prova.RemindOpts
---@field when fun(account: prova.ReminderAccount): boolean|string|nil   # the trigger: falsy → watching; true → due; a string → due, with the string as the report's "why"
---@field requires? string[]   # capability expressions gating evaluation — unmet → UNEVALUATED, never watching

---Declare a **reminder** — an obligation the world creates (the attention account, not the
---evidence account). Not a test: it never enters the tally, the selection, or burndown. The
---condition evaluates after the proofs complete; while it returns falsy the reminder is
---WATCHING (armed and observing — silence in the run output), and when it returns truthy the
---reminder is DUE — attention owed,
---reported in the run, `prova reminders`, and `prova owed`. The message is the instruction: what
---to DO when it fires, because a reminder is discharged by an act, not an assertion.
---
---A due reminder never fails the run by default (the world moving is not a defect in the change
---under test); a lane that promises attention opts in with `heed_reminders = true` in prova.toml
---(or `--heed` for one invocation).
---```lua
---local github = require("prova.github")
---prova.remind("stay current with prova-redis", {
---  requires = { "network" },
---  when = github.released_after("prova-rs/prova-redis", "v1"),  -- or a function(account) of your own
---}, "integrate the new release and bump [dependencies]")
---```
---@param name string
---@param opts prova.RemindOpts
---@param message string   # the instruction — what to do when this fires
function prova.remind(name, opts, message) end

--- Say the capacity hold this state's conducts run under, at load, so `--list --format json` answers it
--- before anything runs (docs/design/verifiers.md#a-listing-says-its-holds). `prova.cargo.configure`
--- says its own `hold`; a package with a conduct of its own calls this the same way. The state's last
--- word is its hold, and an empty `argv` takes it back.
---```lua
---prova.capacity_hold({ "anemnez-swarm-slot", "hold", "--" }, { "swarm" })
---```
---@param argv string[]     # the argv prefix the conduct's run goes under, ending in its own `--`
---@param groups? string[]  # the nextest test groups it is for (none: the whole conduct)
function prova.capacity_hold(argv, groups) end

--- The run's resolved selection (docs/design/verifiers.md#selection-pushdown-into-conducts):
--- what `-k`/`--tags`/`--node` and the lane's baked tags resolved to, exposed so a deputy can
--- narrow its conduct in its framework's own grammar. Plain data; mutating it changes nothing.
---@class prova.Selection
---@field keywords string[]
---@field keyword_excludes string[]
---@field tags string[]
---@field tag_excludes string[]
---@field nodes string[]
---@field covering string[]  # claim addresses whose covering proofs were selected (`--covering`)
---@field lane_tags string[]
---@field lane_tag_excludes string[]
---@field is_empty boolean   # no axis set — an unselected (full) run

--- An opaque fixture-scope value — a member of the `Scope` global.
---@class prova.ScopeRef
---@field scope string   # the scope name ("test"|"flow"|"file"|"suite"|"run")

--- Typed fixture-scope constants (the `scope` argument to `prova.fixture`):
---  * `Scope.Test`  — rebuilt fresh for each test (the default).
---  * `Scope.Flow`  — built once per `prova.flow`, shared across its steps.
---  * `Scope.File`  — built once per file, shared across the file's tests.
---  * `Scope.Suite` — built once per suite (a group of files sharing one state; see `suite.lua`).
---  * `Scope.Run`   — conducted once per RUN, shared across every suite and worker; the value is
---    plain data (each reader gets a copy) — the shared-deputy scope (`prova learn fixtures`).
---@class prova.Scope
---@field Test prova.ScopeRef
---@field Flow prova.ScopeRef
---@field File prova.ScopeRef
---@field Suite prova.ScopeRef
---@field Run prova.ScopeRef
Scope = {}

---@class prova.SuiteConfig
---@field name? string          # display name for the suite (default: the directory name)
---@field requires? string[]    # capabilities gating the whole suite — unmet → every file skips
---@field switch? string        # an opt-in class for every file in the suite: off unless thrown

--- Configure the current suite — call in a `suite.lua` file (a directory's `suite.lua` groups its
--- `*_test.lua` into one suite that shares a Lua state, so `Scope.Suite` fixtures are built once and
--- shared across the files). Test files reference the suite's fixtures by name, e.g. `t:use("db")`.
---@class prova.suite
suite = {}
--- Declare this suite's configuration (see `prova.SuiteConfig`). Call once, at the top of a file.
---@param config prova.SuiteConfig
function suite.config(config) end

-- The top-level `prova.test`/`test_each`/`flow`/`group` register into the file's implicit
-- group (the independent strategy). Inside an explicit group, use the `GroupBuilder` methods.

---Declare an independent test in the file's implicit group. Returns a handle for `depends_on`.
---@overload fun(name: string, factory: fun(t: prova.TestContext)): prova.Test
---@param name string
---@param opts prova.TestOpts
---@param factory fun(t: prova.TestContext)
---@return prova.Test
function prova.test(name, opts, factory) end

---Declare a table-driven test: one test per case. `{placeholder}`s in `name_template` are filled
---from each case table; the case reaches the body as its second argument and as `t.case`. Returns
---the list of generated test handles (any usable in `depends_on`).
---@param name_template string
---@param cases table[]
---@param factory fun(t: prova.TestContext, case: table)
---@return prova.Test[]
function prova.test_each(name_template, cases, factory) end

---Declare a flow: an ordered sequence of steps sharing the flow's scope. Steps run in order
---on one worker; once a step fails, the rest are skipped. The go-to construct when you need
---ordering plus built-up state. Returns a handle usable in `depends_on`.
---@overload fun(name: string, body: fun(flow: prova.FlowBuilder)): prova.Flow
---@param name string
---@param opts prova.FlowOpts            # tags/resources/depends_on apply to the whole flow
---@param body fun(flow: prova.FlowBuilder)
---@return prova.Flow
function prova.flow(name, opts, body) end

---Declare an independent group: an isolated, unordered, parallelizable bag of child units.
---The builder exposes `test`/`flow`/`group` but **no shared-state mechanism** — that is the
---point (invalid states unrepresentable). Returns a handle usable in `depends_on`.
---@overload fun(name: string, body: fun(g: prova.GroupBuilder)): prova.Group
---@param name string
---@param opts prova.GroupOpts
---@param body fun(g: prova.GroupBuilder)
---@return prova.Group
function prova.group(name, opts, body) end

---A **writer** hold on a resource — exclusive: while this unit runs, nothing else may hold that
---token, reader or writer. Name what the test does to the resource (`prova.writes("db")` for a
---migration) and the scheduler derives the rest. Accepts a bare token or an existing ref.
---@param resource prova.ResourceRef|string
---@return prova.ResourceRef
function prova.writes(resource) end

---A **reader** hold on a resource — concurrent: readers of the same token run together, and a
---writer waits for all of them to release before it starts. Accepts a bare token or an existing
---ref, so `prova.reads(prova.port(5432))` widens a port to a shared hold.
---@param resource prova.ResourceRef|string
---@return prova.ResourceRef
function prova.reads(resource) end

---A typed **exclusive** resource for a TCP port — a listener is a writer of its port. Preferred
---over `"port:8080"`: validates the number and can't be mistyped into an unrelated token.
---@param number integer
---@return prova.ResourceRef
function prova.port(number) end

---@deprecated Use `prova.writes` — the pair now names the access mode on both sides.
---@param token string
---@return prova.ResourceRef
function prova.resource(token) end

---@deprecated Use `prova.reads` — the pair now names the access mode on both sides.
---@param resource prova.ResourceRef|string
---@return prova.ResourceRef
function prova.shared(resource) end

---Group tests for reporting. Labeling-only in v1 (does not introduce a new fixture scope).
---@param label string
---@param body fun()
function prova.describe(label, body) end

---Fail this node for a cause in the environment, not the code under proof: a build tool that cannot
---read the workspace, a toolchain that cannot run. The node is `failed` as ever, and its JSON event
---also says `cause = "infra"` with `msg`'s first line as `cause_line`, so a gate can tell an infra red
---from a real one by value. Herald gives no verdict for it and rides again. The cause is the error's
---TYPE, never its text: a proof's own `error()` that quotes infra's words is a plain red. A proof that
---catches this error with `pcall` and re-raises the SAME value (`error(e, 0)`) still says infra,
---deliberately: it passes the cause on. Re-raising its text (`error(tostring(e))`) does not.
---@param msg string
function prova.infra(msg) end

---Which bound passed, when `err` (caught by `pcall`) is the timeout of one of prova's waits, else nil:
---
---    local ok, e = pcall(session.recv, session, { timeout = "5s" })
---    if not ok and prova.timed_out(e) then prova.infra("it never answered") end
---
---It answers `"timeout"` for `recv`, `expect`, `wait` and `accept`, `http` requests, every `wait_for`,
---`prova.retry`, `prova.barrier` and `shell.run`, and `"idle_timeout"` or `"first_byte"` when that
---bound of `shell.run`'s passed. A stream that ended, a connection refused, or any other error is nil. It reads the
---error's TYPE, never its text, so catch the value and don't pass `tostring(e)`. A docker container not
---ready in time is `prova.infra`'s instead, and the row's own timeout ends the row, so no `pcall` sees it.
---@param err any
---@return "timeout"|"idle_timeout"|"first_byte"|nil
function prova.timed_out(err) end

---A bound in seconds, read by the one duration grammar every timeout in prova rides ("250ms", "1.5s",
---"10m", or a bare number of seconds), or nil when it isn't one. A package judging a bound reads it here,
---so it never accepts or refuses what the runtime would not.
---@param bound string|number
---@return number|nil
function prova.seconds(bound) end

---The seconds left before the running row is ended: its wall bound (its own `timeout`, its group's, or the
---run's `--timeout`), or the moment whoever runs prova said it will end the run, whichever is sooner. Nil
---when neither bounds it. A runner says its own in PROVA_RUN_ENDS_AT, as whole seconds since the Unix
---epoch. That moment is wall time, so a step of the system clock moves it; the row's own bound is not moved.
---A wait that must end inside the row is bounded by this, so it ends by its own bound and is never cut off
---by another's.
---@return number|nil
function prova.time_left() end

---Await `millis` milliseconds without blocking the worker (cooperative async). A low-level timing
---primitive, mainly for tests and boot-then-probe waits; prefer `http.wait_for` for readiness polls.
---@param millis integer
function prova.sleep(millis) end

---@class prova.BarrierOpts
---@field timeout? string  # how long to wait for every party (default "30s"); reaching it FAILS the test

---Wait until `parties` participants have arrived at `token`, then release them together.
---
---The concurrency assertion: reaching the far side IS the proof the participants were in flight at
---once, so there is no window to have been lucky in. `prova.sleep` measures timing luck in both
---directions — it fails on a loaded host and passes when a serialized system happens to overlap.
---
---Bounded: `timeout` defaults to 30s and reaching it FAILS the test, naming how many of how many
---arrived. Participants become one atomic selection unit — `-k`, `--node` and `--last-failed` that
---pick some of them leave the rest waiting — so reach for it when concurrency is the property under
---proof, not as a general coordination tool.
---@param token string
---@param parties integer
---@param opts? prova.BarrierOpts
---@return integer position  # 1-based arrival order
function prova.barrier(token, parties, opts) end


---The exec-CLI output-parsing toolkit: turn the text a container CLI returns into Lua values.
---@class prova.parse
prova.parse = {}

---Split into non-empty, trimmed lines.
---@param s string
---@return string[]
function prova.parse.lines(s) end

---Split each non-empty line on `sep` (default tab) into a list of columns.
---@param s string
---@param sep? string
---@return string[][]
function prova.parse.rows(s, sep) end

---Treat the first non-empty line as a header row; return each remaining row as a map keyed by header.
---@param s string
---@param sep? string
---@return table<string, string>[]
function prova.parse.table(s, sep) end

---@class prova.RetryOpts
---@field timeout? string    # overall deadline (default "30s"); an answer past it fails
---@field every? string      # interval between attempts (default "500ms"), shorter as the deadline nears
---@field message? string    # error message on timeout

---Call `fn` repeatedly until it returns a truthy value (a raised error counts as "not ready"), or
---the deadline elapses. Returns the value. A truthy answer that comes past the deadline fails too, saying
---how late it was. An attempt in flight is never cut short, so give a call inside it a shorter timeout of
---its own. The readiness primitive — replaces the hand-rolled
---`for _=1,N do pcall(...) sleep end` loop: `local conn = prova.retry(function() return sqlite.client(url) end)`.
---@generic T
---@param fn fun(): T
---@param opts? prova.RetryOpts
---@return T
function prova.retry(fn, opts) end

---The address a resource is reached at from a given vantage. The host vantage (`resource.url`/
---`host`/`port`) is the mapped port a host process — the test runner — uses; the network vantage
---(`resource.network`) is the alias + container port an in-network consumer — a containerized SUT
---joined to the same topology network — uses.
---@class prova.NetworkVantage
---@field url string      # connection URL at the network authority (alias:container_port)
---@field host string     # the network alias (DNS name on the topology network)
---@field port integer    # the CONTAINER port (not the mapped host port)
---@field alias string    # the alias this resource answers to

---The standard resource shape a containerized recipe/plugin returns.
---@class prova.ContainerResource
---@field url string                    # host-vantage connection URL (127.0.0.1:mapped_port)
---@field host string                   # "127.0.0.1"
---@field port integer                  # the mapped host port
---@field container any                 # the docker Container handle
---@field client? any                   # the attached client (when the spec provides one)
---@field network? prova.NetworkVantage # present when provisioned on a network (opts.network + opts.alias)

---@class prova.ContainerizedSpec
---@field name? string                         # namespace name, for error messages
---@field image? string                        # base image repo (e.g. "redis") — PULLED; `opts.image` fully overrides. Mutually exclusive with `build`
---@field build? string|prova.DockerBuildOpts  # BUILT from a Dockerfile (the system under test) — a string is shorthand for `{ context = … }`. Mutually exclusive with `image`
---@field tag? string                          # default tag for a pulled `image`; `opts.tag` overrides
---@field port? integer                        # primary published port (readiness + url); or use `ports`
---@field ports? integer|(integer|{ container: integer, host: integer })[]  # ports to publish; a `{container,host}` entry fixes the host port
---@field command? string                      # optional container command
---@field env? table<string,string>|fun(opts: table): table<string,string>  # container env (may read opts)
---@field wait? { port?: integer, log?: string }  # readiness probe (default: primary port)
---@field timeout? string                      # readiness deadline (default "60s")
---@field url fun(host_port: integer, opts: table): string  # connection URL from the mapped host port
---@field client? fun(url: string, opts: table, container: any): any  # attach a client (native uses url; docker-exec uses container); omit for black-box
---@field extra? fun(url: string, opts: table, container: any): table  # additional resource fields beyond the trio (e.g. s3 credentials)

---Build a grammar-conformant resource namespace (`{ client?, container }`) from a compact spec — the
---scaffolding every containerized recipe/plugin is authored through, so first-party and third-party
---resources come out the same shape (the tier-agnostic interface). The generated
---`container(ctx, opts?)` provisions via docker, waits, ties teardown to the scope, and returns a
---`prova.ContainerResource`, attaching a managed `client` only when the spec provides a `client`
---factory. `opts.network` (a `docker.network()` handle or name) + `opts.alias` join the resource to
---a topology network and populate `resource.network` — how a containerized SUT reaches it.
---
---The same recipe expresses the **system under test**: give it `build` instead of `image` and the
---image is built from the project's own Dockerfile rather than pulled. A SUT is not a separate
---concept — it is a resource whose image is local, so it inherits the topology auto-join, the
---network vantage, readiness and teardown unchanged, and the suite needs only Docker (no host SDK).
---@param spec prova.ContainerizedSpec
---@return { client?: fun(url: string, opts: table): any, container: fun(ctx: prova.Context, opts?: table): prova.ContainerResource }
function prova.containerized(spec) end

--- `runtime.*` — the Lua-shaped configuration DSL for the whole runtime. Available ONLY in the
--- optional `prova.lua` companion beside `prova.toml`; calling it from a test raises (it configures
--- the environment tests run *in*, and only the companion loads early enough to do that).
---@class prova.runtime
runtime = {}

--- DEPRECATED — declare capabilities in `prova.toml`'s `[capabilities]` instead:
---
---     [capabilities]
---     gpu = { package = "env", capability = "gpu" }
---
--- and move this predicate into that package as an exported `capabilities.gpu` function, where a
--- proof can call it directly. The companion file, this function, the `runtime` global, `[run]
--- config`, `--config`, and `PROVA_CONFIG` retire together
--- (docs/design/deprecations.md#retire-capability-companion).
---
--- Registers a project-wide capability — a fact about what THIS system, as configured, can test: its
--- OS, hardware, and software. A property of the environment, not the code. The name (not the
--- closure) is what lets a skip say what was missing; the predicate is only how it is detected. The
--- name works in both directions: `requires = { "gpu" }` (skip if unmet) and `must_run = ["gpu"]`
--- (fail if unmet). See docs/design/capabilities.md.
---@param name string                          # the capability name used in `requires` / `must_run`
---@param predicate fun(): boolean|string|nil  # true = available · a version string = comparable (`gpu >= 2`) · false/nil = unavailable
function runtime.capability(name, predicate) end

--- The per-package info table, bound only inside a loaded package's own chunks. Not `package` —
--- that is Lua's module table, and shadowing it would take `require` away from exactly the code
--- that needs it.
---@class prova.PackageInfo
---@field dir string  # the directory holding this package's own entry file — its real home, wherever it is consumed (`prova.root` is the CONSUMING package's root)
pkg = {}

---@deprecated Use `pkg` — same table; the `plugin` spelling retires at 1.0.
---@type prova.PackageInfo
plugin = pkg

return prova
