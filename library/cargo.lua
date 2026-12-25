---@meta prova.cargo
-- `require("prova.cargo")` — the Cargo module adapter (docs/plans/module-proofs.md). A workspace
-- member with its own `proofs/` is a MODULE, keyed by the digest of its build closure; a module
-- whose key is unchanged since a fully green conduct is served from the conduct cache, and only
-- stale modules are built and tested, in one nextest run. Proofs always execute: only the conduct
-- is cached. Declared in prova.toml as `[modules] from = ["cargo"]`.

---@class prova.CargoConfigureOpts
---@field profile? string     # the nextest profile; its junit must be enabled (default "default")
---@field junit? string       # that profile's junit file name, under <target>/nextest/<profile>/
---@field args? string[]      # extra `cargo nextest run` arguments (features, --test-threads, …)
---@field run? table          # extra `shell.run` options for the conduct: `env`, `sample`, `idle_timeout`
---@field infra_signs? string[] # words in a failed build's or conduct's output that make it the host's (prova.infra kind "host")
---@field hold? string[]       # an argv prefix ending in `--` the conduct's run phase is held under (a host's capacity hold)
---@field hold_groups? string[] # the nextest test groups the hold is for (`{ "db" }`); every other row runs first, unheld
---@field hold_wait? string|number # the longest a hold may wait for its capacity, beside the run's own bound (default "50m"), shortened to fit what is left of the row
---@field host_load? fun(): number?, number? # the host's one-minute load and CPU count, nil when unread; a row hands its own (default: read from the host)

---@class prova.CargoBuildOpts
---@field args? string[]      # arguments after `cargo build --workspace`
---@field timeout? string     # the build's bound (default "1800s")

---@class prova.cargo
local cargo = {}

--- Set the conduct's nextest profile, junit file name and extra arguments, once, where the
--- package's proofs share setup: every state that may conduct must agree, since whichever asks
--- first conducts for the run.
---@param opts prova.CargoConfigureOpts
function cargo.configure(opts) end

--- The account of module `name` (default: this proof's module) — a junit path, for `junit.load`
--- readers that bind claims to named cases.
---@param t prova.TestContext
---@param name? string
---@return string
function cargo.account(t, name) end

--- Adopt a module's account: every case ingested, red on any failed one, red on an empty one. A
--- leaf that may conduct holds the cargo lock: `locks = { prova.writes("cargo") }`.
--- ```lua
--- local cargo = require("prova.cargo")
--- prova.test("billing's unit cases pass", { locks = { prova.writes("cargo") } }, function(t)
---   cargo.verify(t)
--- end)
--- ```
---@param t prova.TestContext
---@param opts? { module?: string }
---@return prova.JunitReport
function cargo.verify(t, opts) end

--- Build the workspace (`cargo build --workspace`, then `opts.args`), a proof's boot surface before it drives the built
--- binaries. A failure whose output carries one of `infra_signs` (an interrupted call, a process out of file
--- descriptors) fails as `prova.infra` kind "host", so a gate asks again; any other failure is an error with cargo's
--- own last lines.
--- ```lua
--- local cargo = require("prova.cargo")
--- local built = prova.fixture("built", Scope.Run, function() cargo.build() end)
--- ```
---@param opts? prova.CargoBuildOpts
---@return prova.ShellResult
function cargo.build(opts) end

--- A built file as a proof runs it: a copy kept under the hash of its bytes (`<target>/prova-bins/<hash>/<name>`),
--- written once per set of bytes. Every cargo call puts a new file at `target/debug/<name>`, and macOS examines each new
--- file at its first run (many seconds under a loaded gate), so a proof starts the kept copy and meets that once per
--- change. cargo.build's `first_run` readies this copy. A path that isn't there is handed back as it is.
---@param built string the path cargo wrote
---@return string
function cargo.kept(built) end

--- The kept copy (`cargo.kept`) of the program `name` that cargo.build made, under the run's target dir and the profile
--- `opts.args` builds.
--- ```lua
--- local built = prova.fixture("built", Scope.File, function() cargo.build() end)
--- prova.test("serves", function(t) t:use(built); shell.spawn({ cargo.bin("my-server"), "--port", "0" }) end)
--- ```
---@param name string a [[bin]] target's name
---@param opts? { args?: string[] } the build's args, as cargo.build took them
---@return string
function cargo.bin(name, opts) end

--- The host's sign in a failed command's output, or nil: the first of `infra_signs` that `stdout` or `stderr` carries.
--- The one reader a build and a conduct share.
---@param stdout? string
---@param stderr? string
---@return string?
function cargo.host_fault(stdout, stderr) end

--- The conduct directories of `listed` (`pid-<n>` paths, listed before `ps_out` was read) whose process the table
--- `ps_out` (one pid a line) no longer holds: the ones a conduct removes before it makes its own. A directory listed
--- whose pid the table holds is kept, so a run starting between the two reads never loses its directory. Pure.
---@param listed string[]
---@param ps_out? string
---@return string[]
function cargo.gone_siblings(listed, ps_out) end

--- Conduct `cargo nextest run …` under the configured `hold`, the one held conduct: a repo's own nextest leg calls it in
--- place of `shell.run`. With no hold it is `shell.run(argv, opts)`. With one, the tests are built first, unheld
--- (`--no-run`), and a failed build is returned; then `hold .. argv` runs, handed `opts.timeout` in whole seconds as
--- PROVA_CONDUCT_TIMEOUT_SECS. A hold that exits 75 (no capacity) while `extra.artifact` is absent is `prova.infra`
--- kind "host". Name a hold only once its tool is placed on every host that runs the leg, or the leg exits 127.
--- `extra.hold` is this call's hold in place of the configured one, `{}` for none, so a leg that runs no swarm in a
--- held file holds nothing; a hold given, `{}` too, keeps the unheld build phase and its typing.
--- The hold is also handed its longest wait, PROVA_CONDUCT_WAIT_SECS (`hold_wait`, shortened to fit what is left of the
--- row), bounded apart from the run: one that knows it ends the run at `opts.timeout` from when it was held, exit 124,
--- the change's red. One that doesn't waits out of the run's own bound.
--- `opts.timeout` bounds each phase, not the leg: the unheld build and the held run each get it whole, and the wait
--- comes between them, so a leg can take up to twice it and `hold_wait`. Size the window above it knowing that.
---
--- With `hold_groups`, only the rows nextest gives one of those groups run under the hold. Every other row runs first,
--- unheld; then theirs, held; and the two accounts become one at `extra.artifact`, which such a run must name. Both legs
--- share `opts.timeout`. A run with none of those rows never asks for the hold. A hold with no capacity loses its own
--- rows alone, each in the account as a capacity wait, and the call answers code 75. A first leg that fails where the
--- profile fails fast ends the run before the hold is asked. A group that no override gives a test is refused by name,
--- and so is a run in which a listed row ran in neither leg. Groups are read from the repo's nextest configuration, so a
--- row that takes the capacity itself but sits in none of them runs unheld beside the others: have the suite prove that
--- each such row is in its group before it names one here.
---
--- Each held leg says itself in the run's record, in the `timings` set, under the nextest profile it ran:
--- `hold.wait_ms.<profile>`, how long it waited for the hold; `hold.held_ms.<profile>`, how long it then held it; and
--- `hold.rows.<profile>`, how many tests ran under it. A hold with no capacity says its wait, held 0, over 0 rows. What
--- isn't known is absent, never 0, and a run that asked for no hold says none of them.
--- ```lua
--- local cargo = require("prova.cargo")
--- cargo.configure{ hold = { "anemnez-swarm-slot", "hold", "--" } }
--- cargo.conduct({ "cargo", "nextest", "run", "--workspace", "--profile", "prova" },
---   { cwd = prova.root, timeout = "1800s" }, { artifact = prova.root .. "/target/nextest/prova/junit.xml" })
--- ```
---@param argv string[]
---@param opts? table             # `shell.run` options
---@param extra? { artifact?: string, on_no_capacity?: fun(), build_timeout?: string, hold?: string[] }
---@return prova.ShellResult
function cargo.conduct(argv, opts, extra) end

--- A `cargo nextest run` argv that writes its junit in this run's own directory, never the fixed
--- `target/nextest/<profile>/junit.xml` every run in the checkout shares: the argv with `--config-file` naming a copy of
--- the workspace's nextest config whose store is that directory, and the junit path it writes. An argv that is no
--- nextest run, or one naming a `--config-file` of its own, is refused. Hand it the conduct's `env` when that says
--- NEXTEST_PROFILE, so the junit path is that profile's.
--- ```lua
--- local argv, artifact = cargo.own_store({ "cargo", "nextest", "run", "--workspace", "--profile", "prova" })
--- cargo.conduct(argv, { cwd = prova.root }, { artifact = artifact })
--- ```
---@param argv string[]
---@param opts? { junit?: string, env?: table<string, string> } # the junit file's name under the profile (`junit.xml` unless said), and the env its conduct runs with, read for NEXTEST_PROFILE
---@return string[] argv
---@return string artifact
function cargo.own_store(argv, opts) end

---@class prova.CargoOverrun
---@field whose "host"|"change" # whose the overrun is
---@field why string             # its cause, with the history, the bound and the load
---@field load? number           # the host's one-minute load average, nil when unread
---@field ncpu? number           # the host's CPU count, nil when unread
---@field far boolean            # the bound is at least cargo.WARM_FAR times the last run
---@field room boolean           # the load is under cargo.LOADED times the CPUs

--- Whose a run past its bound is: the one judgment of an overrun, which cargo.conduct's warm build reads and any leg
--- may ask for its own bounded phase. The change's only when the phase finished here before (`last`), its bound is at
--- least cargo.WARM_FAR times that run, and the host's load is under cargo.LOADED times its CPUs; otherwise the host's.
--- ```lua
--- local v = cargo.overrun{ bound = "1800s", last = 412.5 }
--- if v.whose == "host" then prova.infra(v.why, { kind = "host" }) else error(v.why) end
--- ```
---@param opts { bound: string|number, last?: number } # the bound that passed; what the phase last took here, nil when it never finished
---@return prova.CargoOverrun
function cargo.overrun(opts) end

--- The seconds the last finished run of this shape took here, or nil when none has (cold): the one warm record
--- cargo.conduct keeps, for a leg that builds or runs outside conduct. A shape is `argv` and the CARGO_*/RUST*
--- environment in `env`, and it reads only while the toolchain and Cargo.lock it was written under still hold. The
--- record lives in the target dir the run builds into: `target` when given, else `env`'s CARGO_TARGET_DIR, else for a
--- `cwd` in another checkout the dir `prova dirs` answers there, else this run's own. Nil (cold) when unread. Hand it
--- to cargo.overrun as `last`.
--- ```lua
--- local build = { "cargo", "build", "--workspace", "--all-targets" }
--- local v = cargo.overrun{ bound = "1800s", last = cargo.last{ argv = build, cwd = root } }
--- ```
---@param shape { argv: string[], cwd?: string, env?: table<string, string>, target?: string }
---@return number|nil
function cargo.last(shape) end

--- Record that a run of this shape finished here in `seconds`, so the next cargo.last of it is warm: the record
--- cargo.conduct writes once its build finishes. Call it only for a run that finished; one that overran records nothing.
---@param shape { argv: string[], cwd?: string, env?: table<string, string>, target?: string, seconds: number }
function cargo.finished(shape) end

return cargo
