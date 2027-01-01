-- prova.cargo — the Cargo module adapter (docs/plans/module-proofs.md).
--
-- A change runs exactly the tests it can reach: each workspace member is a module, its key is the
-- digest of its build CLOSURE (its own directory and those of the local crates it depends on, the
-- files rustc's dep-info says it embeds, the test-only reads `[modules] reads` names, the lock file
-- and toolchain), and its account is CACHED by that key once a conduct passes every one of its
-- cases. The first `verify`/`account` of a run conducts every stale module in ONE nextest over one
-- workspace build; every other module's account is served from the cache, each case marked with
-- the run that executed it. Proofs always execute: only the conduct is cached.
--
--   local cargo = require("prova.cargo")
--   cargo.configure{ profile = "prova", args = { "--features", "x/y" } }   -- once, optional
--   prova.test("scm's unit cases pass", { switch = "ut" }, function(t) cargo.verify(t) end)
--
-- A leaf that may conduct holds the token the conduct contends on: `locks = { prova.writes("cargo") }`.

-- By their canonical names: a suite chooses its own ambient globals (`[globals] inject`), and a run with no manifest has
-- none, so a bundled package never reads one.
local fs, hash, json, junit, shell, measure = prova.fs, prova.hash, prova.json, prova.junit, prova.shell, prova.measure

local cargo = {}

local settings = {
  profile = "default", -- the nextest profile; its junit must be enabled ([profile.<p>.junit] path)
  junit = "junit.xml", -- that profile's junit file name, under <target>/nextest/<profile>/
  args = {},           -- extra `cargo nextest run` arguments (features, --test-threads, …)
  run = {},            -- extra `shell.run` options for the conduct: `env`, `sample`, `idle_timeout`
  -- A command the conduct's RUN phase is held under, as an argv prefix ending in its own `--` (a host's capacity
  -- hold, e.g. `{ "anemnez-swarm-slot", "hold", "--" }`): set, prova builds the tests first (`nextest run --no-run`,
  -- unheld, so no hold is spent on a compile), then runs `hold .. nextest run`. A hold that exits 75 (EX_TEMPFAIL) with
  -- no junit had no capacity, so the conduct is infra kind "host", never the change's red (ergon:E/real-swarm-slot-per-leg).
  -- The hold is handed the run's bound (`run.timeout`), in whole seconds, as PROVA_CONDUCT_TIMEOUT_SECS, and the
  -- longest it may wait before the run begins as PROVA_CONDUCT_WAIT_SECS (`hold_wait`).
  hold = {},
  -- The nextest test groups the hold is for, by their names in .config/nextest.toml (`{ "db" }`). Set, a run goes in
  -- two legs: every row outside them first, with no hold, then theirs under one hold, the two accounts joined in the
  -- one junit. So capacity is held only while what needs it runs, and a wait that ends with none loses those rows
  -- alone. A row that takes the capacity itself belongs in a group: outside one it runs beside others, unheld.
  hold_groups = {},
  -- The longest a hold may wait for its capacity, beside the run's own bound and never out of it: another leg may hold
  -- that capacity for longer than half of this run's timeout, and a wait that ends first loses the run to the queue.
  -- Unsaid, "50m", with `hold_groups` too: a wait that ends there loses only the groups' rows, but whoever runs this
  -- has no verdict without them and runs all of it again, the unheld rows first. It was "15m", shorter than the
  -- longest leg it met, so a run behind one gave up every time.
  hold_wait = false,
  -- The workspace's own programs that the tests start (a daemon, a server), each run once between the build and the
  -- run: a name, run as `<name> --version`, or an argv (`{ "demod", "help" }`). An operating system may examine a
  -- freshly built program the first time it runs (macOS does, for an unsigned one: 16 to 19 s has been seen), and a
  -- test that starts it meets that wait inside its own start bound. The test binaries need no entry: nextest runs each
  -- once itself, to list its tests.
  first_run = {},
  -- How long each first run may take. Past it the host hasn't let the program start, so it is infra kind "host".
  first_run_within = "120s",
  -- A conduct that writes no junit and whose own output carries one of these is the host's, never the change's: said
  -- by prova.infra (kind "host"), so a gate asks again rather than calling it red (ergon:E/prova-eintr-fixture-infra).
  -- The default is the operating system's own words for an interrupted call (ld's "errno=4 (Interrupted system call)",
  -- cargo's "failed to determine current working directory: Interrupted system call"). A house may add signs; a sign
  -- that a test's own output could carry ("timed out") would turn a real red into infra, so it never belongs here.
  -- One more is the host's alone (ergon:E/prova-build-host-faults-infra, stoa f312ba7c01da): a process out of file
  -- descriptors ("Too many open files", EMFILE, sccache under a loaded sweep), which no compile error carries. A sign
  -- must be said only when it is the failure: a build budget's "not now: retry later" is printed beside a build that
  -- goes on anyway, so it would make every real red on a full volume read as infra, and it is never one.
  infra_signs = { "Interrupted system call", "Too many open files" },
  -- How busy the host is, for a warm build past its bound (ergon:E/conduct-warm-overrun-reads-load): a function that
  -- answers the one-minute load average and the CPU count, or nil when they can't be read. The default reads them
  -- from the host (`sysctl` on macOS, /proc on Linux). A row hands its own, so a proof judges by value, never by
  -- whatever the machine it runs on is doing.
  host_load = false,
}

--- Set the conduct's nextest profile, junit file name and extra arguments. Call it where the
--- package's proofs share setup (a suite file or a local package): every state that may conduct
--- must agree, since whichever state asks first conducts for the run.
function cargo.configure(opts)
  for k, v in pairs(opts or {}) do
    if settings[k] == nil then
      error("prova.cargo.configure: unknown option " .. tostring(k) .. " (profile, junit, args, run, hold, hold_groups, hold_wait, first_run, first_run_within, infra_signs, host_load)", 2)
    end
    if (k == "hold_wait" or k == "first_run_within") and prova.seconds(v) == nil then
      error("prova.cargo.configure: " .. k .. " is a bound, as \"600s\", \"50m\" or seconds, not " .. tostring(v), 2)
    end
    if k == "hold_groups" then
      for _, g in ipairs(type(v) == "table" and v or { false }) do
        if type(g) ~= "string" then
          error("prova.cargo.configure: hold_groups is a list of nextest test groups' names", 2)
        end
      end
    end
    if k == "first_run" then
      for i, entry in ipairs(type(v) == "table" and v or { false }) do
        if type(entry) ~= "string" and (type(entry) ~= "table" or type(entry[1]) ~= "string") then
          error("prova.cargo.configure: first_run is a list of programs, each a name or an argv; entry " .. i
            .. " is neither", 2)
        end
      end
    end
    settings[k] = v
  end
  -- Said at load, so a listing answers the hold before anything runs (docs/design/verifiers.md#a-listing-says-its-holds).
  if prova.capacity_hold then prova.capacity_hold(settings.hold, settings.hold_groups) end
end

local function run(argv)
  return shell.run(argv, { cwd = prova.root, merge_stderr = false, idle_timeout = "600s" })
end

local function tail(text, n)
  local lines = {}
  for l in (text or ""):gmatch("[^\n]+") do lines[#lines + 1] = l end
  return table.concat(lines, "\n", math.max(1, #lines - (n or 40) + 1))
end

--- The host's sign in a failed command's output, or nil: the first of `infra_signs` that `stdout` or `stderr`
--- carries. One reader for every path that runs cargo, so a build and a conduct judge a host fault alike.

--- The unheld build's bound in a bounded leg when `extra.build_timeout` doesn't say one (ergon:E/conduct-build-bound).
cargo.BUILD_TIMEOUT = "600s"

--- The directory a conduct writes in its target dir once a build there finishes, one record per build shape
--- (ergon:E/conduct-warm-overrun-reads-load): the target is warm for that shape, so a later build of it past its bound
--- may be the change's (D's must warm-overrun-is-the-changes). Inside the target, so a swept target is cold. Each record
--- holds [warm_key]'s value and how long its recent builds took ([cargo.WARM_KEPT] of them, the newest last), and reads
--- warm only while the key still matches. A shape is
--- the build's own argv and the environment cargo reads for it, so a leg whose build adds dev-dependencies, features
--- or a profile another leg never built reads cold, the host's (herald 42994d2701fd: a "warm" target whose --no-run
--- build of the tests compiled artichoke-server for the first time).
cargo.WARM_MARK = ".prova-conduct-warm"

--- How many finished builds of a shape its record keeps. What the shape takes is the middle of them, the lower of two:
--- one honestly long rebuild doesn't raise it, so a later overrun is still judged by what the shape can do, and one
--- build with nothing to do doesn't sink it to a time no real build meets.
cargo.WARM_KEPT = 5

--- A warm build past its bound is the change's only when its bound is at least this many times what a warm build of
--- the same shape takes, there: anything nearer is a host running slow, not a change that made its build slow.
cargo.WARM_FAR = 3

--- A host whose one-minute load average is at least this many times its CPU count is over-committed: a warm build
--- past its bound there is the host's, whatever its history says.
cargo.LOADED = 1.0

--- This run's root: the suite's, or under `prova eval` (which has none) the process's directory.
local function run_root()
  return prova.root or os.getenv("PWD") or "."
end

--- What makes a target cold besides being empty (D m/76197): the toolchain and the dependency graph. A rustc or
--- Cargo.lock change rebuilds everything, so a mark written under another one reads cold, never blaming whoever lands
--- first after a bump. `rustc -vV`'s commit-hash (in the conduct's cwd, so rust-toolchain.toml holds) and Cargo.lock's
--- SHA-256; a rustc that doesn't answer is said as such, the same each time.
local function warm_key(opts)
  local cwd = opts.cwd or run_root()
  local ok, r = pcall(shell.run, { "rustc", "-vV" }, { cwd = cwd, env = opts.env, timeout = "30s" })
  local commit = ok and r.code == 0 and (r.stdout or ""):match("commit%-hash:%s*(%S+)") or "unanswered"
  local lock = cwd .. "/Cargo.lock"
  local digest = hash.sha256(fs.exists(lock) and fs.read(lock) or "")
  return "rustc " .. commit .. "\nCargo.lock " .. digest .. "\n"
end

--- The record of this build's shape in `target`: [cargo.WARM_MARK]/<sha-256 of the argv and the environment cargo
--- reads, cut to 16>. CARGO_TARGET_DIR is the target itself, so it is no part of the shape.
local function shape_record(target, build, opts)
  local parts = { table.concat(build, "\0") }
  local env = {}
  for k, v in pairs(opts.env or {}) do
    if (k:match("^CARGO_") or k:match("^RUST")) and k ~= "CARGO_TARGET_DIR" then env[#env + 1] = k .. "=" .. v end
  end
  table.sort(env)
  parts[#parts + 1] = table.concat(env, "\0")
  parts[#parts + 1] = os.getenv("RUSTFLAGS") or ""
  return target .. "/" .. cargo.WARM_MARK .. "/" .. hash.sha256(table.concat(parts, "\n")):sub(1, 16)
end

--- The seconds each kept build of a shape took, oldest first, from its record while that still holds `key`; else none.
local function warm_builds(record, key)
  local text = fs.exists(record) and fs.read(record) or ""
  local kept = {}
  if text:sub(1, #key) == key then
    for seconds in (text:sub(#key + 1):match("^seconds([%d%. ]+)") or ""):gmatch("%S+") do
      kept[#kept + 1] = tonumber(seconds)
    end
  end
  return kept
end

--- The seconds a warm build of a shape takes: the middle of its kept builds, or nil when there are none (cold).
local function warm_seconds(record, key)
  local kept = warm_builds(record, key)
  table.sort(kept)
  return kept[math.ceil(#kept / 2)]
end

--- The host's one-minute load average and CPU count, or nil: by `sysctl` on macOS, /proc and nproc on Linux, each
--- bounded, so an unanswering host says nil and the overrun is the host's.
local function read_host_load()
  local function run_ok(argv)
    local ok, r = pcall(shell.run, argv, { timeout = "10s" })
    return ok and r.code == 0 and r.stdout or nil
  end
  local avg = run_ok({ "sysctl", "-n", "vm.loadavg" })
  if avg then
    local load = tonumber(avg:match("([%d%.]+)"))
    local ncpu = tonumber((run_ok({ "sysctl", "-n", "hw.ncpu" }) or ""):match("(%d+)"))
    return load, ncpu
  end
  if fs.exists("/proc/loadavg") then
    local load = tonumber(fs.read("/proc/loadavg"):match("^([%d%.]+)"))
    local ncpu = tonumber((run_ok({ "nproc" }) or ""):match("(%d+)"))
    return load, ncpu
  end
  return nil, nil
end

--- A bound in seconds by the runtime's own duration grammar (prova.seconds), nil when it isn't one.
local function seconds_of(bound)
  return prova.seconds(bound)
end

--- Whose a run past its bound is: the one judgment of an overrun (ergon:E/conduct-warm-overrun-reads-load), which
--- cargo.conduct's warm build reads and any leg may call for its own bounded phase (D m/80738: a gold run's suite).
---
---   local v = cargo.overrun{ bound = "1800s", last = 412.5 }   -- last: what this phase takes here, or nil
---   if v.whose == "host" then prova.infra(v.why, { kind = "host" }) else error(v.why) end
---
--- `bound` is the bound that passed ("600s", "10m" or seconds); `last` is the seconds the same phase takes on this
--- host when it finishes (cargo.last), nil when it never has (cold). It answers `whose` ("host" or "change"), `why` (the cause,
--- with the numbers), `load`, `ncpu`, `far` and `room`. A phase is the change's only when it ran here before, its
--- bound is at least cargo.WARM_FAR times that, and the host's one-minute load is under cargo.LOADED times its CPU
--- count. Cold, a bound near the history, an over-committed host, or a load that can't be read is the host's. The load
--- is cargo.configure's host_load when given (a row's, by value), else read from the host, each read bounded.
function cargo.overrun(opts)
  opts = opts or {}
  local bound = seconds_of(opts.bound)
  if not bound then
    error("prova.cargo.overrun: bound is the bound that passed, as \"600s\", \"1.5m\", \"10m\" or seconds, not "
      .. tostring(opts.bound), 2)
  end
  local last = opts.last
  if last ~= nil and type(last) ~= "number" then
    error("prova.cargo.overrun: last is the seconds this phase takes here, or nil when it never finished, not a "
      .. type(last), 2)
  end
  local load, ncpu
  if settings.host_load then load, ncpu = settings.host_load() else load, ncpu = read_host_load() end
  local room = (load and ncpu and ncpu > 0 and load < cargo.LOADED * ncpu) and true or false
  if not last then
    return { whose = "host", far = false, room = room, load = load, ncpu = ncpu,
      why = string.format("cold: this phase never finished here, so nothing of the change can be judged by it "
        .. "(its bound %s s; the host's load is %s on %s CPUs)", string.format("%g", bound), tostring(load), tostring(ncpu)) }
  end
  local far = bound >= cargo.WARM_FAR * last
  local numbers = string.format("a warm build of this shape takes %.1f s here, its bound is %s s (%s× is far); "
    .. "the host's load is %s on %s CPUs", last, string.format("%g", bound), tostring(cargo.WARM_FAR), tostring(load),
    tostring(ncpu))
  if far and room then
    return { whose = "change", far = far, room = room, load = load, ncpu = ncpu, why = numbers }
  end
  local cause = not far and "its bound is near what a warm build of this shape takes, so the host is running slow"
    or (load and ncpu) and "the host is over-committed" or "the host's load could not be read"
  return { whose = "host", far = far, room = room, load = load, ncpu = ncpu, why = cause .. " (" .. numbers .. ")" }
end

--- Whether `path` is `root` or inside it, as spelled.
local function within(path, root)
  path, root = path:gsub("/+$", ""), root:gsub("/+$", "")
  return path == root or path:sub(1, #root + 1) == root .. "/"
end

--- The target dir a run builds into, where its warm record lives (H's should the-record-sits-with-the-build):
--- `opts.target` when given; else `opts.env`'s CARGO_TARGET_DIR (cargo run directly honours it, as conduct's is); else,
--- for a cwd outside this run's checkout, the dir a run there settles into, asked of `prova dirs` (one resolution with
--- every run's: another checkout's space is replaced by that checkout's own); else this run's own, settled at start
--- into the process's CARGO_TARGET_DIR, else `<cwd>/target`. Nil when `prova dirs` couldn't answer, so a reader reads
--- cold (the host's) and a writer writes nothing, never a record beside a build that isn't there.
local function target_of(opts)
  if opts.target and opts.target ~= "" then return opts.target end
  local env = opts.env or {}
  if env.CARGO_TARGET_DIR and env.CARGO_TARGET_DIR ~= "" then return env.CARGO_TARGET_DIR end
  local cwd = opts.cwd or run_root()
  if not within(cwd, run_root()) then
    -- `prova dirs` bounds its own cargo metadata at 60 s; this call's bound sits outside it (rule 4).
    local ok, r = pcall(shell.run, { prova.bin, "dirs", "--json" }, { cwd = cwd, env = opts.env, timeout = "90s" })
    local said = ok and r.code == 0 and pcall(json.decode, r.stdout) and json.decode(r.stdout) or nil
    return said and said.target or nil
  end
  local dir = os.getenv("CARGO_TARGET_DIR")
  if dir and dir ~= "" then return dir end
  return cwd .. "/target"
end

--- The directory under a target dir where the build `argv` puts its programs: the profile's (`debug`, `release`, or a
--- custom one by its name), under the triple's when one is named. Pure.
local function profile_dir(argv)
  local profile, triple = "debug", nil
  for i, a in ipairs(argv) do
    if a == "--" then break end
    if a == "--release" or a == "-r" then profile = "release" end
    local named = a:match("^%-%-cargo%-profile=(.+)$") or (a == "--cargo-profile" and argv[i + 1])
      or (argv[2] == "build" and (a:match("^%-%-profile=(.+)$") or (a == "--profile" and argv[i + 1]))) or nil
    if named then profile = (named == "dev" or named == "test") and "debug" or named == "bench" and "release" or named end
    triple = a:match("^%-%-target=(.+)$") or (a == "--target" and argv[i + 1]) or triple
  end
  return triple and (triple .. "/" .. profile) or profile
end

--- Run each of `settings.first_run` once, from where the build `argv` put it, so the host's first look at a fresh
--- program is over before a test starts it. What the program answers is not judged: having run at all is the point,
--- and a broken one is its tests' to say. A name the build didn't make is an error, since nothing was readied; one that
--- outruns `first_run_within` is infra kind "host", after `on_host` when given.
local function first_runs(argv, opts, on_host)
  if #settings.first_run == 0 then return end
  local target = target_of(opts)
  if not target then
    error("prova.cargo: first_run needs the run's target dir, and `prova dirs` couldn't say it", 0)
  end
  local dir = target .. "/" .. profile_dir(argv)
  for _, entry in ipairs(settings.first_run) do
    local line = type(entry) == "string" and { entry, "--version" } or { table.unpack(entry) }
    local name = line[1]
    line[1] = dir .. "/" .. name
    if not fs.exists(line[1]) then
      error(string.format("prova.cargo: first_run names %s, and the build made no %s. Name a [[bin]] of a package this "
        .. "build covers (for a nextest run, one with integration tests).", name, line[1]), 0)
    end
    local ok, r = pcall(shell.run, line, { cwd = opts.cwd, env = opts.env, timeout = settings.first_run_within })
    if not ok then
      if prova.timed_out(r) ~= "timeout" then error(r, 0) end
      if on_host then on_host() end
      prova.infra(string.format("prova.cargo: this host hadn't let %s start and finish within %s of its first run, so "
        .. "no test was run (no verdict on the change)", name, tostring(settings.first_run_within)), { kind = "host" })
    end
  end
end

--- A shape's face, checked: { argv, cwd, env } as cargo.last and cargo.finished take it, refused by name otherwise.
local function shape_of(site, shape)
  if type(shape) ~= "table" or type(shape.argv) ~= "table" or #shape.argv == 0 then
    error(site .. ": argv is the build's or run's argv, a non-empty list of strings", 3)
  end
  for i, a in ipairs(shape.argv) do
    if type(a) ~= "string" then error(string.format("%s: argv[%d] is a %s, not a string", site, i, type(a)), 3) end
  end
  if shape.env ~= nil and type(shape.env) ~= "table" then
    error(site .. ": env is the environment the shape runs with, a table of strings, not a " .. type(shape.env), 3)
  end
  if shape.target ~= nil and type(shape.target) ~= "string" then
    error(site .. ": target is the cargo target dir the run builds into, a path, not a " .. type(shape.target), 3)
  end
  local opts = { cwd = shape.cwd, env = shape.env, target = shape.target }
  local target = target_of(opts)
  if not target then return nil, nil end
  return shape_record(target, shape.argv, opts), warm_key(opts)
end

--- The seconds a run of this shape takes here, the middle of its last few that finished (cargo.WARM_KEPT), or nil when
--- none has (cold): the one warm record
--- cargo.conduct keeps (D m/81032), read as conduct reads it. A shape is `argv` and the environment cargo reads from
--- `env` (CARGO_*, RUST*), and a record reads only while the toolchain and Cargo.lock it was written under still hold.
--- The record lives in the target dir the run builds into, so a swept target reads cold (H's should
--- the-record-sits-with-the-build): `target` when given; else `env`'s CARGO_TARGET_DIR; else, for a `cwd` in another
--- checkout (a render), the dir a run there settles into, as `prova dirs` answers it; else this run's own. Nil (cold)
--- when that can't be read. Hand the answer to cargo.overrun as `last`:
---
---   local last = cargo.last{ argv = build, cwd = root }
---   local v = cargo.overrun{ bound = "1800s", last = last }
---@param shape { argv: string[], cwd?: string, env?: table<string, string>, target?: string }
---@return number|nil
function cargo.last(shape)
  local record, key = shape_of("prova.cargo.last", shape)
  if not record then return nil end
  return warm_seconds(record, key)
end

--- Record that a run of this shape finished here in `seconds`, so the next cargo.last of it is warm (D m/81032): the
--- record cargo.conduct writes once its build finishes, written the same way. Call it only for a run that finished
--- (exit 0); a run that overran or failed records nothing. Its dir is resolved as cargo.last's, so the two meet; when
--- it can't be read nothing is written.
---@param shape { argv: string[], cwd?: string, env?: table<string, string>, target?: string, seconds: number }
function cargo.finished(shape)
  local record, key = shape_of("prova.cargo.finished", shape)
  local seconds = shape.seconds
  if type(seconds) ~= "number" or seconds < 0 or seconds ~= seconds or seconds == math.huge then
    error("prova.cargo.finished: seconds is how long the run took, a number of seconds, not " .. tostring(seconds), 2)
  end
  if not record then return end
  local kept = warm_builds(record, key)
  kept[#kept + 1] = seconds
  local said = {}
  for i = math.max(1, #kept - cargo.WARM_KEPT + 1), #kept do said[#said + 1] = string.format("%.3f", kept[i]) end
  fs.mkdir(record:match("^(.*)/[^/]+$"))
  fs.write(record, key .. "seconds " .. table.concat(said, " ") .. "\n")
end

--- Kept between a hold's wait and the bound around it, for the hold to say it had no capacity and be read.
cargo.WAIT_MARGIN = 60

--- How long a hold may wait for its capacity before a run bounded by `run` seconds begins (nil: unbounded), or nil for
--- the hold's own rule, as before this one (half of the run's bound at most, spent out of it). Pure. The wait is
--- `longest`, shortened to fit what is left of the row (`left`, nil when unbounded) after the whole run, and to end
--- inside an `idle` bound, since a hold that waits may say nothing. A row too short for more than the hold's own rule
--- would wait keeps that rule, so it never ends sooner than it did.
--- `alone` is a wait with nothing to fall back on (a split run's, whose first leg is done): always said, however short.
local function longest_wait(opts)
  local wait, own = opts.longest, opts.alone and 0 or (opts.run or 0) / 2
  if opts.left then
    if not opts.run then return nil end
    wait = math.min(wait, opts.left - opts.run - cargo.WAIT_MARGIN)
  end
  if opts.alone then wait = math.max(wait, 1) end
  if wait <= own then return nil end
  if opts.idle then wait = math.min(wait, math.max(opts.idle - cargo.WAIT_MARGIN, 1)) end
  return math.floor(wait)
end

--- The profile a `cargo nextest run` argv names, which is what its leg is called in the record.
local function profile_of(argv)
  for i, a in ipairs(argv) do
    if a == "--" then break end
    if a == "-P" or a == "--profile" then return argv[i + 1] end
    local joined = a:match("^%-%-profile=(.+)$")
    if joined then return joined end
  end
  return "default"
end

local holds = 0

--- A hold's marker older than this was left by a run killed between its grant and its read
--- (a killed run). No hold waits and then runs for a day, so another run's live marker is never this old.
cargo.MARKER_KEPT = 24 * 3600

--- Remove each `prova-hold-<unix secs>-…` marker under `dir` written more than MARKER_KEPT before `now`.
local function forget_old_markers(dir, now)
  local ok, found = pcall(fs.glob, dir, "prova-hold-*")
  if not ok then return end
  for _, path in ipairs(found) do
    local at = tonumber(path:match("/prova%-hold%-(%d+)%-[^/]*$"))
    if at and now - at > cargo.MARKER_KEPT then pcall(fs.remove_all, path) end
  end
end

--- `argv` as a hold is handed it: the moment it starts is when the hold was granted, so it writes that down and becomes
--- the command. Read, never worked out from how long the tests took, which would count a second build check as a wait.
--- Answers the argv and a function reading when that was, in Unix seconds, nil when nothing started. A host with no
--- `sh` runs `argv` as it is, and its wait is not said.
local function marked(argv)
  if not fs.exists("/bin/sh") then return argv, function() return nil end end
  holds = holds + 1
  local dir, now = ((os.getenv("TMPDIR") or "/tmp"):gsub("/+$", "")), os.time()
  forget_old_markers(dir, now)
  local at = string.format("%s/prova-hold-%d-%d-%s", dir, now, holds, tostring({}):match("0x(%x+)") or "")
  fs.remove_all(at)
  local line = { "/bin/sh", "-c", '{ date +%s > "$0"; } 2>/dev/null; exec "$@"', at }
  for _, a in ipairs(argv) do line[#line + 1] = a end
  return line, function()
    local said = fs.exists(at) and tonumber((fs.read(at):gsub("%s+$", ""))) or nil
    fs.remove_all(at)
    return said
  end
end

--- Say in the run's record what a held leg waited for its hold and then held it, beside `run.lock_wait_ms`, so a wait
--- is never read as testing. `rows` is how many tests ran under it, when the caller knows.
local function record_hold(argv, waited, held_for, rows)
  local leg = profile_of(argv)
  measure.record("hold.wait_ms." .. leg, waited * 1000, { set = "timings" })
  measure.record("hold.held_ms." .. leg, held_for * 1000, { set = "timings" })
  if rows then measure.record("hold.rows." .. leg, rows, { set = "timings" }) end
end

--- Run `argv` under `hold`, its wait for capacity and its own bound handed to the hold apart. Answers the run's result,
--- when the hold had no capacity so nothing ran, why, and how long it waited, in seconds (nil when not known). `split`
--- says this is a split run's second leg, and `rows` how many tests it runs, when that is known before it does.
local function run_held(hold, argv, opts, extra, split, rows)
  -- The run's bound and the hold's wait, each handed by name, and the wall around both their sum, so the wait for
  -- capacity ends, exit 75, inside it (D's should the-holds-wait-sits-inside-the-conducts-bound): never killed mid-wait
  -- with no junit, read as red. A hold that doesn't know the wait caps itself at half the run's bound, as before.
  local bound = seconds_of(opts.timeout)
  local held_opts = {}
  for k, v in pairs(opts) do held_opts[k] = v end
  local env = {}
  for k, v in pairs(opts.env or {}) do env[k] = v end
  if type(bound) == "number" then
    env.PROVA_CONDUCT_TIMEOUT_SECS = tostring(math.floor(bound))
  end
  local wait = #hold > 0 and longest_wait{ run = bound, left = prova.time_left(),
    idle = seconds_of(opts.idle_timeout), alone = split,
    longest = seconds_of(settings.hold_wait or "50m") } or nil
  if wait then
    env.PROVA_CONDUCT_WAIT_SECS = tostring(wait)
    if bound then held_opts.timeout = string.format("%ds", math.ceil(bound) + wait + cargo.WAIT_MARGIN / 2) end
  end
  held_opts.env = env
  local held = {}
  for _, a in ipairs(hold) do held[#held + 1] = a end
  local line, granted_at = argv, nil
  if #hold > 0 then line, granted_at = marked(argv) end
  for _, a in ipairs(line) do held[#held + 1] = a end
  local asked = os.time()
  local ran = shell.run(held, held_opts)
  local waited
  if granted_at then
    local ended, granted = os.time(), granted_at()
    -- Nothing started: the whole of it was the wait, when the hold says so (75); else the hold itself failed.
    if granted then
      waited = math.max(granted - asked, 0)
    elseif ran.code == 75 then
      waited = ended - asked
    end
    if waited then
      local accounted = extra.artifact and fs.exists(extra.artifact) and #junit.load(extra.artifact).cases or nil
      local ran_under = rows or accounted
      if not granted then ran_under = 0 end
      record_hold(argv, waited, granted and math.max(ended - granted, 0) or 0, ran_under)
    end
  end
  -- Exit 75 is the hold's "no capacity" only under a hold: unheld, it is the run's own exit.
  if #hold > 0 and ran.code == 75 and not (extra.artifact and fs.exists(extra.artifact)) then
    local said = (ran.stderr and ran.stderr ~= "") and ran.stderr or (ran.stdout or "")
    return ran, string.format("prova.cargo: the conduct's hold (%s) exited 75, EX_TEMPFAIL: it had no capacity, "
      .. "so nothing ran (no verdict on the change):\n%s", table.concat(hold, " "), tail(said, 20)), waited
  end
  -- The hold ended the run at the run's own bound: the same red a bounded run gives unheld.
  if wait and ran.code == 124 and not (extra.artifact and fs.exists(extra.artifact)) then
    error(string.format("prova.cargo: the conduct's run outran its timeout %s, counted from when it was held:\n%s",
      tostring(opts.timeout), tail((ran.stderr and ran.stderr ~= "") and ran.stderr or (ran.stdout or ""), 20)), 0)
  end
  return ran, nil, waited
end

-- ── Two legs of one run ──────────────────────────────────────────────────────────────────────────────────────────
-- A hold is for the rows that need it: held around a whole suite, one host's one
-- slot kept every other suite waiting for tests that never touch what it guards. With `hold_groups`, a conduct runs
-- every other row first, unheld, then the groups' rows under one hold, and joins the two accounts into one.

--- nextest's options that pick tests, build, or find configuration, so `list` takes them as `run` does; every other
--- option is the runner's or the reporter's, and `list` refuses it. The value says whether the option takes one.
local LIST_TAKES = {
  ["-p"] = true, ["--package"] = true, ["--workspace"] = false, ["--all"] = false, ["--exclude"] = true,
  ["--lib"] = false, ["--bins"] = false, ["--bin"] = true, ["--examples"] = false, ["--example"] = true,
  ["--tests"] = false, ["--test"] = true, ["--benches"] = false, ["--bench"] = true, ["--all-targets"] = false,
  ["-F"] = true, ["--features"] = true, ["--all-features"] = false, ["--no-default-features"] = false,
  ["--build-jobs"] = true, ["-r"] = false, ["--release"] = false, ["--cargo-profile"] = true, ["--target"] = true,
  ["--target-dir"] = true, ["--manifest-path"] = true, ["--locked"] = false, ["--offline"] = false,
  ["--frozen"] = false, ["--config"] = true, ["-Z"] = true, ["--run-ignored"] = true, ["--partition"] = true,
  ["--ignore-default-filter"] = false, ["-P"] = true, ["--profile"] = true, ["--config-file"] = true,
  ["--tool-config-file"] = true,
}
local FILTER = { ["-E"] = true, ["--filterset"] = true, ["--filter-expr"] = true }
--- The runner's and reporter's options that take a value, so a value is never read as a test's name.
local RUN_VALUE = {
  ["-j"] = true, ["--test-threads"] = true, ["--jobs"] = true, ["--retries"] = true, ["--max-fail"] = true,
  ["--no-tests"] = true, ["--failure-output"] = true, ["--success-output"] = true, ["--status-level"] = true,
  ["--final-status-level"] = true, ["--message-format"] = true, ["--message-format-version"] = true,
  ["--show-progress"] = true, ["--color"] = true, ["--cargo-message-format"] = true,
}

--- A `cargo nextest run` argv read once: where its options start (`from`), its filtersets, its profile, its config
--- files (the repo's, then each tool's), what it says of failing fast (nil when it doesn't), and `without_filters`,
--- the argv less its filtersets. Nil for any other command. Pure.
local function read_run(argv, env)
  local at = argv[1] and argv[1]:match("[^/]+$") == "cargo" and 2 or nil
  if at and (argv[at] or ""):sub(1, 1) == "+" then at = at + 1 end
  if not at or argv[at] ~= "nextest" or (argv[at + 1] ~= "run" and argv[at + 1] ~= "r") then return nil end
  local r = { at = at + 1, filters = {}, tools = {}, without = {}, list = {},
    profile = (env or {}).NEXTEST_PROFILE or os.getenv("NEXTEST_PROFILE") }
  for i = 1, at do r.without[i] = argv[i]; r.list[i] = argv[i] end
  r.without[at + 1] = "run"
  r.list[at + 1] = "list"
  local i = at + 2
  while i <= #argv do
    local a = argv[i]
    if a == "--" then
      r.tail = { table.unpack(argv, i) }
      break
    end
    local flag, value, words = a, nil, 1
    if a:match("^%-%-[^=]+=") then
      flag, value = a:match("^(%-%-[^=]+)=(.*)$")
    elseif a:match("^%-[%a]..*") and not a:match("^%-%-") then
      flag, value = a:sub(1, 2), a:sub(3):gsub("^=", "")
    elseif FILTER[a] or LIST_TAKES[a] or RUN_VALUE[a] then
      value, words = argv[i + 1], 2
    end
    local takes = LIST_TAKES[flag]
    if FILTER[flag] then
      r.filters[#r.filters + 1] = value
    else
      for n = i, i + words - 1 do r.without[#r.without + 1] = argv[n] end
      if takes ~= nil or a:sub(1, 1) ~= "-" then
        for n = i, i + words - 1 do r.list[#r.list + 1] = argv[n] end
      end
      if flag == "--profile" or flag == "-P" then r.profile = value end
      if flag == "--config-file" then r.config = value end
      if flag == "--tool-config-file" then r.tools[#r.tools + 1] = (value or ""):match("^[^:]+:(.*)$") end
      if flag == "--no-fail-fast" or flag == "--nff" then r.fail_fast = false end
      if flag == "--fail-fast" or flag == "--ff" or flag == "--max-fail" then r.fail_fast = value ~= "all" end
    end
    i = i + words
  end
  r.profile = r.profile or "default"
  return r
end

--- `words` with one more filterset, `and`ed to those the run already had, before its `--`. Pure.
local function narrowed(run, words, filter)
  local out = { table.unpack(words) }
  local expr = filter
  if #run.filters > 0 then
    local any = "(" .. table.concat(run.filters, ") | (") .. ")"
    expr = expr and ("(" .. any .. ") & (" .. expr .. ")") or any
  end
  if expr then out[#out + 1] = "-E"; out[#out + 1] = expr end
  for _, a in ipairs(run.tail or {}) do out[#out + 1] = a end
  return out
end

--- The filterset of the rows nextest puts in any of `groups`, from the run's own configuration, so a row is listed
--- once, where its group is given; and whether the profile fails fast. An override is nextest's: the first that names
--- a group for a row wins, the profile's before the default's, the repo's file before a tool's.
local function group_rows(run, groups, cwd)
  local repo = run.config or (cwd .. "/.config/nextest.toml")
  if repo:sub(1, 1) ~= "/" then repo = cwd .. "/" .. repo end
  local files = { repo, table.unpack(run.tools) }
  local configs = {}
  for _, path in ipairs(files) do
    if fs.exists(path) then configs[#configs + 1] = prova.toml.decode(fs.read(path)) end
  end
  local function each_profile(name, visit)
    local parent
    for _, c in ipairs(configs) do
      local p = (c.profile or {})[name]
      if p then
        visit(p)
        parent = parent or p.inherits
      end
    end
    if name ~= "default" then each_profile(parent or "default", visit) end
  end
  local wanted, used = {}, {}
  for _, g in ipairs(groups) do wanted[g] = true end
  local mine, others, fail_fast = {}, {}, nil
  each_profile(run.profile, function(p)
    if fail_fast == nil and p["fail-fast"] ~= nil then
      local said = p["fail-fast"]
      fail_fast = type(said) == "table" and said["max-fail"] ~= "all" or said == true
    end
    for _, o in ipairs(p.overrides or {}) do
      local group = o["test-group"]
      if group then
        if o.platform and wanted[group] then
          error("prova.cargo: hold_groups: an override giving group " .. group .. " names a platform, which no "
            .. "filterset can say: say it in the override's filter, or leave the group out", 0)
        end
        local rows = "(" .. (o.filter or "all()") .. ")"
        if wanted[group] then
          used[group] = true
          mine[#mine + 1] = #others > 0 and ("(" .. rows .. " - (" .. table.concat(others, " | ") .. "))") or rows
        elseif not o.platform then
          others[#others + 1] = rows
        end
      end
    end
  end)
  for _, g in ipairs(groups) do
    if not used[g] then
      error(string.format("prova.cargo: hold_groups names %s, and no override of profile %s gives a test that group "
        .. "(read: %s)", g, run.profile, table.concat(files, ", ")), 0)
    end
  end
  return table.concat(mine, " | "), fail_fast ~= false
end

--- The tests nextest would run for `argv`, as a set of "<binary id> <test>" and how many. The build is done, so the
--- listing only asks each test program for its names.
local function listed(argv, opts)
  local line = { table.unpack(argv) }
  local at = #line + 1
  for i, a in ipairs(line) do if a == "--" then at = i; break end end
  table.insert(line, at, "--message-format=json")
  local r = shell.run(line, { cwd = opts.cwd, env = opts.env, merge_stderr = false, timeout = cargo.BUILD_TIMEOUT })
  local said = r.code == 0 and ("\n" .. r.stdout):match("\n(%b{})")
  if not said then
    local sign = cargo.host_fault(r.stdout, r.stderr)
    local why = string.format("prova.cargo: nextest couldn't list the run's tests (exit %s), so no leg was run:\n%s",
      tostring(r.code), tail(r.stderr, 20))
    if sign then prova.infra(why, { kind = "host" }) end
    error(why, 0)
  end
  local set, n = {}, 0
  for id, suite in pairs(json.decode(said)["rust-suites"] or {}) do
    for name, case in pairs(suite.testcases or {}) do
      if case["filter-match"].status == "matches" then
        set[id .. " " .. name] = { suite = id, name = name }
        n = n + 1
      end
    end
  end
  return set, n
end

--- The rows of a set, in one order.
local function sorted(set)
  local out = {}
  for key in pairs(set) do out[#out + 1] = key end
  table.sort(out)
  return out
end

local function xml(text)
  return (text:gsub("[&<>\"]", { ["&"] = "&amp;", ["<"] = "&lt;", [">"] = "&gt;", ['"'] = "&quot;" }))
end

--- An account saying each of `rows` never had its capacity, typed as a row's own wait is, so its readers hold the run
--- as the host's and the rows that did run keep their verdicts.
local function write_unheld(path, rows, why)
  local out = { '<testsuites name="prova-no-capacity">' }
  for _, key in ipairs(sorted(rows)) do
    local row = rows[key]
    out[#out + 1] = string.format('<testsuite name="%s" tests="1"><testcase name="%s" classname="%s">'
      .. '<error type="capacity wait" message="%s"/></testcase></testsuite>', xml(row.suite), xml(row.name),
      xml(row.suite), xml("capacity wait: " .. why))
  end
  out[#out + 1] = "</testsuites>"
  fs.write(path, table.concat(out, "\n"))
end

--- An account saying each of `rows` has no verdict because the leg that ran them wrote none, with `why`: a red, the
--- leg's own, so the rows the other leg ran keep their verdicts beside it.
local function write_unaccounted(path, rows, why)
  local out = { '<testsuites name="prova-no-account">' }
  for _, key in ipairs(sorted(rows)) do
    local row = rows[key]
    out[#out + 1] = string.format('<testsuite name="%s" tests="1"><testcase name="%s" classname="%s">'
      .. '<error type="no account" message="%s"/></testcase></testsuite>', xml(row.suite), xml(row.name),
      xml(row.suite), xml(why))
  end
  out[#out + 1] = "</testsuites>"
  fs.write(path, table.concat(out, "\n"))
end

--- How long nextest says the run at `path` took, in seconds, or nil.
local function ran_for(path)
  return tonumber(fs.read(path):match("<testsuites[^>]-%stime=\"([%d%.]+)\""))
end

--- Refuse an account that isn't exactly the run's own list: a row neither leg ran would be lost without a word.
local function check_whole(path, want)
  local have, lost = {}, {}
  for _, c in ipairs(junit.load(path).cases) do have[c.suite .. " " .. c.name] = true end
  for _, key in ipairs(sorted(want)) do if not have[key] then lost[#lost + 1] = key end end
  if #lost > 0 then
    error(string.format("prova.cargo: %d test(s) nextest lists were run by neither leg, held or unheld:\n  %s", #lost,
      table.concat(lost, "\n  ", 1, math.min(#lost, 20))), 0)
  end
end

--- The run in two legs: `unheld(argv, opts)` for every row outside the hold's groups, then `held(argv, opts)` for
--- theirs. Both share the run's bound, so the leg is no longer than it was. Nil when the run isn't split: no groups,
--- no nextest run, or no row in one of the two (then `whole` says which one it all is).
local function in_legs(argv, opts, extra, held)
  local run = #settings.hold_groups > 0 and read_run(argv, opts.env) or nil
  if not run then return nil end
  local groups, fail_fast = group_rows(run, settings.hold_groups, opts.cwd or run_root())
  if run.fail_fast ~= nil then fail_fast = run.fail_fast end
  local all, total = listed(narrowed(run, run.list), opts)
  local theirs, held_count = listed(narrowed(run, run.list, groups), opts)
  if held_count == 0 then return shell.run(argv, opts) end
  if held_count == total then return nil end
  local artifact = extra.artifact
  if not artifact then
    error("prova.cargo.conduct: a run split by hold_groups writes two accounts and joins them: say where its junit is, "
      .. "cargo.conduct(argv, opts, { artifact = \"…/junit.xml\" })", 0)
  end
  -- One file of capacity notes for both legs, kept apart from the run's own, which each nextest empties as it starts.
  local env, notes = {}, (opts.env or {}).PROVA_INFRA_FILE
  for k, v in pairs(opts.env or {}) do env[k] = v end
  if not notes then
    notes = artifact .. ".capacity-notes.tsv"
    fs.remove_all(notes)
    env.PROVA_INFRA_FILE = notes
  end
  local leg_opts = {}
  for k, v in pairs(opts) do leg_opts[k] = v end
  leg_opts.env = env
  fs.remove_all(artifact)
  local first = shell.run(narrowed(run, run.without, "not (" .. groups .. ")"), leg_opts)
  -- No account: nextest never ran its tests, and the caller says so of the run as it would of a whole one.
  if not fs.exists(artifact) then return first end
  local took = first.duration or 0
  io.stderr:write(string.format("prova.cargo: %d test(s) ran with no hold in %.0f s; %d wait for it\n",
    total - held_count, took, held_count))
  if first.code ~= 0 and fail_fast then return first end
  local aside = artifact .. ".unheld"
  fs.copy(artifact, aside)
  fs.remove_all(artifact)
  local bound = seconds_of(opts.timeout)
  if bound then leg_opts.timeout = string.format("%ds", math.max(math.floor(bound - took), 1)) end
  local started = os.time()
  local second, why, waited = held(narrowed(run, run.without, groups), leg_opts, held_count)
  if why then
    write_unheld(artifact, theirs, why)
    io.stderr:write(string.format("prova.cargo: the hold waited %.0f s and had no capacity, so %d test(s) never ran\n",
      os.time() - started, held_count))
  elseif not fs.exists(artifact) then
    -- The held leg wrote no account: its rows are said with its own exit and words, and the first leg's account
    -- stands beside them, never lost with it.
    local said = (second.stderr and second.stderr ~= "") and second.stderr or (second.stdout or "")
    write_unaccounted(artifact, theirs, string.format("the held leg exited %s and wrote no account:\n%s",
      tostring(second.code), tail(said, 20)))
    io.stderr:write(string.format("prova.cargo: the held leg exited %s and wrote no account, so %d test(s) have no "
      .. "verdict\n", tostring(second.code), held_count))
  else
    local ran = ran_for(artifact) or 0
    io.stderr:write(string.format("prova.cargo: the hold waited %s, then %d test(s) ran in %.0f s\n",
      waited and string.format("%.0f s", waited) or "a time it didn't say", held_count, ran))
  end
  junit.capacity(aside, notes, { out = aside })
  junit.capacity(artifact, notes, { out = artifact })
  junit.union({ aside, artifact }, { out = artifact })
  -- Every row ran when neither leg stopped at a red: 100 is nextest's own for a run with failures.
  local ended = { [0] = true, [100] = not fail_fast }
  if why or (ended[first.code] and ended[second.code]) then check_whole(artifact, all) end
  fs.remove_all(aside)
  if why then return { code = 75, stdout = first.stdout, stderr = first.stderr, duration = first.duration } end
  return first.code ~= 0 and first or second
end

--- Conduct `cargo nextest run …` (`argv`, with `shell.run` options `opts`) under the configured hold, the one
--- implementation of a held conduct (ergon:E/real-swarm-slot-per-leg). A suite whose unit-test leg runs nextest by
--- hand calls it in place of `shell.run`, so its leg is held as prova.cargo's own conduct is:
---
---   local cargo = require("prova.cargo")
---   cargo.configure{ hold = { "anemnez-swarm-slot", "hold", "--" } }
---   cargo.conduct({ "cargo", "nextest", "run", "--workspace", "--profile", "prova" }, { cwd = prova.root, timeout = "1800s" })
---
--- With no hold configured and no `first_run` it is `shell.run(argv, opts)`. With `first_run` alone, the build phase
--- below, each program's first run, then the run. With a hold, the tests are built first, unheld (the same argv
--- less `--no-fail-fast`, plus `--no-run`), so no hold is spent on a compile, and a failed build is returned as the
--- conduct's result. Then `hold .. argv` runs, handed the run's bound (`opts.timeout`) in whole seconds as
--- PROVA_CONDUCT_TIMEOUT_SECS and its longest wait as PROVA_CONDUCT_WAIT_SECS. The two are bounded apart: the conduct's
--- wall is their sum, and a hold that knows both ends the run at its own bound, exit 124, however long it waited. A hold that exits 75 (EX_TEMPFAIL) had no
--- capacity, so nothing ran: it is said by prova.infra, kind "host", never the change's red. `extra.artifact`, when
--- given, is the junit the run writes, and the 75 is read as the hold's only while that file is absent;
--- `extra.on_no_capacity` runs just before the infra is said. `extra.hold` is this call's hold in place of the
--- configured one, `{}` for none: a leg that runs no swarm, in a file whose deputy is held, passes `{ hold = {} }`. A
--- hold given, `{}` too, keeps the unheld build phase below (its own bound, cold the host's and warm the change's); only
--- a file with no hold configured and none given is plain `shell.run`.
---
--- The hold's command must be on the host's PATH: a host that doesn't have it placed exits 127, "couldn't run", a red
--- (H's nit hold-before-placed). Name a hold only once its tool is placed on every host that runs the leg
--- (`fabric placed --product <tool>`).
---
--- The two phases are bounded apart, so the leg's whole is their sum (H's should phases-sum-to-the-ceiling,
--- ergon:E/conduct-build-bound): the unheld build by `extra.build_timeout` (default "600s" when `opts.timeout` is set;
--- a gate's build is warm), and the held run by `opts.timeout`. A build that outruns its bound ends there, never as
--- the run's: infra kind host on a cold target (no build has finished there, [cargo.WARM_MARK]: the host's), and red for
--- the author on a warm one (the change's own build is the slow one). Size the sum (600 s plus the run's) inside the
--- gate's window above it, and say it beside the leg.
function cargo.conduct(argv, opts, extra)
  opts = opts or {}
  extra = extra or {}
  -- `extra.hold`, when given, is this call's hold in place of the configured one, `{}` for none (J m/80178, G's should
  -- no-swarm-no-slot): a leg in a file whose deputy needs the real-swarm slot, but which runs no swarm itself, holds
  -- nothing, since slots are the gate's bottleneck.
  local hold = settings.hold
  if extra.hold ~= nil then
    if type(extra.hold) ~= "table" then
      error("prova.cargo.conduct: extra.hold is an argv prefix ending in `--`, or {} for none, not a "
        .. type(extra.hold), 2)
    end
    hold = extra.hold
  end
  -- Plain shell.run only for a file with no hold configured, none given, and no first_run to fit between the phases. A hold given, {} too, keeps the unheld
  -- build phase with its own bound and its cold/warm typing (H's should empty-hold-keeps-the-build-phase), so a leg that
  -- holds no slot still builds under its own bound, cold the host's and warm the change's.
  if #hold == 0 and extra.hold == nil and #settings.first_run == 0 then
    return shell.run(argv, opts)
  end
  local build = {}
  -- nextest refuses --no-fail-fast beside --no-run (a run-phase flag, with nothing to run).
  for _, a in ipairs(argv) do
    if a ~= "--no-fail-fast" then build[#build + 1] = a end
  end
  build[#build + 1] = "--no-run"
  local build_opts = {}
  for k, v in pairs(opts) do build_opts[k] = v end
  -- A leg with no wall bound (prova.cargo's own verify, bounded by idle progress) has no sum to keep, so its build
  -- stays as its run is; a bounded leg's build gets its own bound.
  build_opts.timeout = extra.build_timeout or (opts.timeout and cargo.BUILD_TIMEOUT) or nil
  -- Refused here, before anything runs, never first met after the build overran (H's nit on e-cargo-overrun).
  if build_opts.timeout ~= nil and seconds_of(build_opts.timeout) == nil then
    error("prova.cargo.conduct: extra.build_timeout is the unheld build's bound, as \"600s\", \"1.5m\", \"10m\" or "
      .. "seconds, not " .. tostring(build_opts.timeout), 2)
  end
  -- Read before the build, by value: whether a build of this shape has finished in this target before, and how long
  -- it took.
  local target = target_of(opts)
  local mark = target and shape_record(target, build, opts) or "(the run's target dir, unread)"
  local last = cargo.last{ argv = build, cwd = opts.cwd, env = opts.env }
  local ok, built = pcall(shell.run, build, build_opts)
  if not ok then
    if prova.timed_out(built) == "timeout" then
      local over = string.format("prova.cargo: the conduct's build (unheld, --no-run) outran its build_timeout %s, so "
        .. "the held run never began", build_opts.timeout)
      local fix = "a leg whose warm build is honestly longer says cargo.conduct(argv, opts, { build_timeout = \"…\" }), "
        .. "its sum with the run's timeout inside the gate's window"
      local cause
      if last then
        -- Warm for this shape. The change's red only when the change made its own build slow (a heavy expansion, a
        -- build script that hangs), which shows as a bound far past what this shape last took here, on a host with
        -- room. Called infra that would be gated again and again, never told (D's must
        -- warm-overrun-is-the-changes). A host running slow (a loaded Studio, a cache shared with a sweep) shows as
        -- neither, so it is the host's (ergon:E/conduct-warm-overrun-reads-load, herald 42994d2701fd).
        local judged = cargo.overrun{ bound = build_opts.timeout, last = last }
        if judged.whose == "change" then
          error(string.format("%s, on a warm target (%s: a build of this shape finished there under this rustc and "
            .. "Cargo.lock), with the host not over-committed, so this change's build is the slow one (%s); %s.\n%s",
            over, mark, judged.why, fix, tail(tostring(built), 20)), 0)
        end
        cause = judged.why
      else
        -- Cold: the host's, as a hold with no capacity is (L's should cold-build-is-the-hosts). A lent sweep, a new
        -- worker or a build shape this target never finished builds from nothing, and nothing of the change ran, so
        -- it is infra kind host, taken back or tried again.
        cause = string.format("its target was cold for this build (no record of its shape in %s under this rustc "
          .. "and Cargo.lock), so the host's first build of it is the cause", cargo.WARM_MARK)
      end
      local why = string.format("%s (no verdict on the change): %s; %s.\n%s", over, cause, fix,
        tail(tostring(built), 20))
      if extra.on_no_capacity then extra.on_no_capacity() end
      prova.infra(why, { kind = "host" })
      return { code = 124, stdout = "", stderr = why }
    end
    error(built, 0)
  end
  if built.code ~= 0 then return built end
  -- A finished build makes the target warm for its shape, with how long it took. Best effort: a record that can't be
  -- written leaves the next overrun read as cold, the host's, as today.
  pcall(cargo.finished, { argv = build, cwd = opts.cwd, env = opts.env, seconds = built.duration or 0 })
  -- And in the run's record, beside the hold's, so a reader of the record splits a leg into its build and the rest by
  -- value: `build.ms.<profile>`, set timings.
  pcall(measure.record, "build.ms." .. profile_of(argv), (built.duration or 0) * 1000, { set = "timings" })
  -- Unheld, as the build is: no capacity is spent on the host's first look at a program.
  first_runs(argv, opts, extra.on_no_capacity)
  if #hold > 0 then
    local ran = in_legs(argv, opts, extra, function(line, leg, rows)
      return run_held(hold, line, leg, extra, true, rows)
    end)
    if ran then return ran end
  end
  local ran, why = run_held(hold, argv, opts, extra, false)
  if why then
    if extra.on_no_capacity then extra.on_no_capacity() end
    prova.infra(why, { kind = "host" })
  end
  return ran
end
function cargo.host_fault(stdout, stderr)
  for _, sign in ipairs(settings.infra_signs) do
    if (stdout or ""):find(sign, 1, true) or (stderr or ""):find(sign, 1, true) then return sign end
  end
  return nil
end

--- Build the workspace (`cargo build --workspace`, then `opts.args`), as a proof's boot surface does before it drives
--- the built binaries. A failure whose output carries a host's sign fails as prova.infra kind "host", so a gate asks
--- again rather than bouncing the change; any other failure is an error naming cargo's own last lines. `opts.timeout`
--- bounds it (default 1800s). Each of cargo.configure's `first_run` is then run once, as cargo.conduct does. Returns the
--- command's result.
function cargo.build(opts)
  opts = opts or {}
  local argv = { "cargo", "build", "--workspace" }
  for _, a in ipairs(opts.args or {}) do argv[#argv + 1] = a end
  local r = shell.run(argv, { cwd = prova.root, merge_stderr = false, timeout = opts.timeout or "1800s" })
  if r.code == 0 then
    first_runs(argv, {})
    return r
  end
  local said = (r.stdout or "") .. "\n" .. (r.stderr or "")
  local sign = cargo.host_fault(r.stdout, r.stderr)
  if sign then
    prova.infra(string.format("prova.cargo: cargo build exited %s, its output naming the host's %q (so this is no "
      .. "verdict on the change):\n%s", tostring(r.code), sign, tail(said, 60)), { kind = "host" })
  end
  error(string.format("prova.cargo: cargo build exited %s:\n%s", tostring(r.code), tail(said, 60)), 0)
end

-- The line Horai's cargo wrapper prints once nextest has exited and before its own post-check
-- (horai l-nextest-101-said). What follows it is the wrapper's rebuild, never nextest's: a red's
-- excerpt ends here, or the post-check's warnings push nextest's own error out of it (E m/38080:
-- substrate sweep 1795664637094 kept 60 lines of the post-check and lost the cause).
local POST_CHECK = "horai: post-check begins"

-- `text` up to the wrapper's post-check line, or all of it when no wrapper ran.
local function own_output(text)
  text = text or ""
  local at = text:sub(1, #POST_CHECK) == POST_CHECK and 1 or text:find("\n" .. POST_CHECK, 1, true)
  if not at then return text end
  return text:sub(1, at - 1)
end

-- `a/b/../c` as `a/c`: rustc writes an embedded file as its crate wrote it
-- (`c/src/../../data/x.txt`), which read raw looks like a file inside `c`.
local function normalize(path)
  local out = {}
  for part in path:gmatch("[^/]+") do
    if part == ".." then
      out[#out] = nil
    elseif part ~= "." then
      out[#out + 1] = part
    end
  end
  return (path:sub(1, 1) == "/" and "/" or "") .. table.concat(out, "/")
end

local function rel(path)
  path = normalize(path)
  local root = prova.root .. "/"
  return path:sub(1, #root) == root and path:sub(#root + 1) or nil
end

local function dirname(path)
  return path:match("^(.*)/[^/]*$") or path
end

-- Every file a target's dep-info lists: what rustc read to build it, `include_str!`/
-- `include_bytes!` and build-script `rerun-if-changed` paths included. Both of cargo's layouts:
-- `<build>/debug/deps/<crate>-<hash>.d` and the newer `<build>/debug/build/<pkg>/<hash>/out/…d`.
-- A relative entry is relative to the workspace root, where cargo ran rustc.
local function dep_info(build_dir, workspace_root)
  local by_crate = {}
  local debug = build_dir .. "/debug"
  if not fs.exists(debug) then return by_crate end
  local files = {}
  for _, pat in ipairs({ "deps/*.d", "build/**/*.d" }) do
    for _, d in ipairs(fs.glob(debug, pat)) do files[#files + 1] = d end
  end
  for _, d in ipairs(files) do
    local crate = d:match("([^/]+)%-%x+%.d$")
    if crate then
      crate = crate:gsub("^lib", "")
      local text = fs.read(d)
      local first = text:match("^[^\n]*") or ""
      local list = first:match("^.-[^\\]:%s(.*)$") or ""
      list = list:gsub("\\ ", "\0")
      local entries = by_crate[crate] or {}
      for f in list:gmatch("%S+") do
        f = f:gsub("%z", " ")
        if f:sub(1, 1) ~= "/" then f = workspace_root .. "/" .. f end
        entries[#entries + 1] = f
      end
      by_crate[crate] = entries
    end
  end
  return by_crate
end

local GLOBAL_INPUTS = { "Cargo.lock", "Cargo.toml", "rust-toolchain", "rust-toolchain.toml",
  ".cargo/config.toml", ".config/nextest.toml" }

-- The graph: every workspace member, its directory, and its closure's paths. `nil, why` when the
-- graph cannot be read (docs/plans/module-proofs.md#honesty-rules-beside-phase-2s): the caller
-- then conducts every module, and says so.
local METADATA = { "cargo", "metadata", "--format-version", "1", "--locked", "--offline" }

-- One fetch of what the lock names, when the offline read finds this host's cargo never had it (a crate version a
-- newer lock names, a git checkout): bounded by its own 300 s, and never a lock update (--locked).
cargo.GRAPH_FETCH_TIMEOUT = "300s"

local function graph()
  local meta = run(METADATA)
  -- cargo's own `error:` line, else its first.
  local function headline(said)
    return said:match("[^\n]*error:[^\n]*") or said:match("[^\n]+") or "no output"
  end
  local fetch_said
  if meta.code ~= 0 then
    -- Offline, cargo reads only its own cache: a host that never fetched what the lock names can't read the graph,
    -- which is neither the change's fault nor the host's. Fetch once, then read offline again.
    -- A fetch past its bound raises; caught, it is a fetch that didn't answer, said as that.
    local ok, fetched = pcall(shell.run, { "cargo", "fetch", "--locked" },
      { cwd = prova.root, merge_stderr = false, timeout = cargo.GRAPH_FETCH_TIMEOUT })
    if ok and fetched.code == 0 then
      meta = run(METADATA)
    elseif ok then
      fetch_said = "cargo fetch --locked failed: " .. headline(fetched.stderr or fetched.stdout or "")
    else
      fetch_said = "cargo fetch --locked failed: no answer within " .. cargo.GRAPH_FETCH_TIMEOUT
        .. " (" .. headline(tostring(fetched)) .. ")"
    end
  end
  if meta.code ~= 0 then
    -- The offline read's own line first, so whoever keys on a failure's first line reads cargo's words, then the
    -- fetch's, so a host that can't reach a source says so rather than only what the offline read blamed.
    local said = meta.stderr or meta.stdout or ""
    local fetch = fetch_said and (fetch_said .. "\n") or ""
    return nil, "cargo metadata failed: " .. headline(said) .. "\n" .. fetch .. tail(said, 8)
  end
  local m = json.decode(meta.stdout)
  local pkgs, local_ids = {}, {}
  for _, p in ipairs(m.packages) do
    pkgs[p.id] = p
    if p.source == nil or p.source == json.null then local_ids[p.id] = true end
  end
  local nodes = {}
  for _, n in ipairs((m.resolve or {}).nodes or {}) do nodes[n.id] = n end
  local build_dir = (m.build_directory ~= json.null and m.build_directory) or m.target_directory
  local infos = dep_info(build_dir, m.workspace_root)
  local function crates_of(p, all_targets)
    local out = {}
    for _, t in ipairs(p.targets) do
      local kinds = table.concat(t.kind, ",")
      if all_targets or kinds:match("lib") or kinds:match("custom%-build") or kinds:match("proc%-macro") then
        out[#out + 1] = (t.name:gsub("%-", "_"))
      end
    end
    return out
  end
  local reads = prova.modules.reads or {}
  local modules = {}
  for _, id in ipairs(m.workspace_members) do
    local p = pkgs[id]
    -- The closure: the member with every edge kind (its tests compile its dev-dependencies), then
    -- the crates those reach through normal and build edges only.
    local seen, order, queue = { [id] = true }, { id }, { { id = id, root = true } }
    while #queue > 0 do
      local at = table.remove(queue, 1)
      for _, d in ipairs((nodes[at.id] or {}).deps or {}) do
        local follow = at.root
        for _, k in ipairs(d.dep_kinds or {}) do
          if k.kind == nil or k.kind == json.null or k.kind == "build" then follow = true end
        end
        if follow and not seen[d.pkg] and local_ids[d.pkg] then
          seen[d.pkg] = true
          order[#order + 1] = d.pkg
          queue[#queue + 1] = { id = d.pkg, root = false }
        end
      end
    end
    local paths, dirs = {}, {}
    for _, cid in ipairs(order) do
      local dir = rel(dirname(pkgs[cid].manifest_path))
      if dir then dirs[#dirs + 1] = dir; paths[#paths + 1] = dir end
    end
    local function inside_a_dir(r)
      for _, dir in ipairs(dirs) do
        if r == dir or r:sub(1, #dir + 1) == dir .. "/" then return true end
      end
      return false
    end
    local target_rel = rel(m.target_directory)
    for _, cid in ipairs(order) do
      for _, crate in ipairs(crates_of(pkgs[cid], cid == id)) do
        for _, f in ipairs(infos[crate] or {}) do
          local r = rel(f)
          if r and not inside_a_dir(r) and not (target_rel and r:sub(1, #target_rel + 1) == target_rel .. "/") then
            paths[#paths + 1] = r
          end
        end
      end
    end
    for _, r in ipairs(reads[p.name] or {}) do paths[#paths + 1] = r end
    for _, g in ipairs(GLOBAL_INPUTS) do paths[#paths + 1] = g end
    modules[p.name] = { dir = rel(dirname(p.manifest_path)) or ".", paths = paths }
  end
  return { modules = modules, target_dir = m.target_directory, workspace_root = m.workspace_root }
end

local function toolchain()
  local r = run({ "rustc", "-vV" })
  return r.code == 0 and r.stdout or "rustc unknown"
end

--- The conduct directories of `listed` (pid-<n> paths, listed BEFORE `ps_out` was read) whose process `ps_out` (the
--- process table, one pid a line) no longer holds: the ones run_dir removes. A directory listed is a process's that was
--- running or had ended by the time the table was read, so a pid the table holds is kept, and one it doesn't is gone. Pure.
function cargo.gone_siblings(listed, ps_out)
  local live, gone = {}, {}
  for n in (ps_out or ""):gmatch("%d+") do live[n] = true end
  for _, p in ipairs(listed) do
    local pid = p:match("/pid%-(%d+)$")
    if pid and not live[pid] then gone[#gone + 1] = p end
  end
  return gone
end

-- This process's own directory for its conducts, under the build's prova-cargo/: two prova processes in one checkout (a
-- withdrawn sweep's prova that ran on beside the next, two agents in one tree) each have their own, so neither removes,
-- nor reads, what the other wrote. One process's runs share it, one after another, as a plant's clean and planted runs
-- do, which judge an account by its path. Named by the pid the run id carries; a sibling whose process is gone is
-- removed, judged by the process table, never by a time read off the disk.
local function run_dir(base)
  local pid = (prova.run_id or ""):match("%-(%d+)$")
  local own = pid and ("pid-" .. pid) or ("pid-unknown-" .. (tostring({}):match("0x(%x+)") or "0"))
  -- The directories first, then the process table: a run that starts between the two has a directory the listing
  -- missed and a process the table holds, so it is never removed. In the other order its directory was listed and its
  -- process not yet in the table, and a live run's directory went.
  local listed = fs.glob(base, "pid-*")
  local ps = shell.run({ "ps", "-axo", "pid=" }, { timeout = "10s" })
  if ps.code == 0 then
    for _, p in ipairs(cargo.gone_siblings(listed, ps.stdout)) do fs.remove_all(p) end
  end
  return base .. "/" .. own
end

-- The nextest config this run conducts under: the workspace's own, its `[store]` replaced by one in the run's directory,
-- so the junit nextest writes is at a path only this run names (`--config-file`, which nextest reads in place of
-- .config/nextest.toml). A fixed store, shared by every run in the checkout, is how two conducts wrote one junit.xml and
-- one of them parsed a torn file. The workspace's store is read in the two ways TOML says it: a `[store]` table (a
-- comment after its header too), and a dotted `store.…` key at the top level. Both go, and the run's is put in.
local function own_store(workspace_root, dir)
  local cfg = workspace_root .. "/.config/nextest.toml"
  local kept, in_store = {}, false
  for line in ((fs.exists(cfg) and fs.read(cfg) or "") .. "\n"):gmatch("([^\n]*)\n") do
    if line:match("^%s*%[") then in_store = line:match("^%s*%[store%]%s*$") ~= nil or line:match("^%s*%[store%]%s*#") ~= nil end
    -- A dotted `store.dir = …` at the top level is the same table, said another way: it goes too.
    if not in_store and not line:match("^%s*store%.") then kept[#kept + 1] = line end
  end
  kept[#kept + 1] = "[store]"
  kept[#kept + 1] = string.format("dir = %q", dir .. "/nextest")
  local path = dir .. "/nextest.toml"
  fs.write(path, table.concat(kept, "\n") .. "\n")
  return path, dir .. "/nextest"
end

-- How many stores this process has made, so each call has its own directory.
local own_calls = 0

--- A `cargo nextest run` of a deputy's own (a product's proofs/ut/nextest.prova.lua) that writes its junit where only
--- this run reads it: `argv` with `--config-file` naming a copy of the workspace's .config/nextest.toml whose store is in
--- this run's own directory, and the path of the junit that run writes, `<store>/<profile>/<junit>` (`opts.junit` is the
--- profile's junit file name, default "junit.xml"; `opts.env` the env its conduct will run with, so a NEXTEST_PROFILE said
--- there names the profile as nextest will read it). A fixed target/nextest/<profile>/junit.xml is shared by every run in
--- the checkout, and a run read another's torn file there. Its directory is apart from cargo.accounts', which clears
--- its own as it starts. Refused: an argv that is no `cargo nextest run`, or one that names a --config-file of its own.
---
---   local argv, artifact = cargo.own_store({ "cargo", "nextest", "run", "--workspace", "--profile", "prova" })
---   cargo.conduct(argv, { cwd = prova.root, timeout = "1800s" }, { artifact = artifact })
function cargo.own_store(argv, opts)
  opts = opts or {}
  local r = read_run(argv, opts.env)
  if not r then
    error("prova.cargo.own_store: " .. table.concat(argv, " ") .. " is no `cargo nextest run`", 2)
  end
  if r.config then
    error("prova.cargo.own_store: the argv names its own --config-file (" .. r.config .. "): the store is the run's, "
      .. "so leave it out and say the profile in a --tool-config-file", 2)
  end
  local g = graph()
  local base = run_dir((g and g.target_dir or (prova.root .. "/target")) .. "/prova-own")
  -- One directory per call, so two deputies of one run never share one, the same argv twice included.
  own_calls = own_calls + 1
  local dir = base .. "/" .. hash.sha256(table.concat(argv, "\0")):sub(1, 12) .. "-" .. own_calls
  fs.remove_all(dir)
  fs.mkdir(dir)
  local config, store = own_store(g and g.workspace_root or prova.root, dir)
  local out = { table.unpack(argv) }
  table.insert(out, r.at + 1, "--config-file")
  table.insert(out, r.at + 2, config)
  return out, store .. "/" .. r.profile .. "/" .. (opts.junit or "junit.xml")
end

-- THE run's accounts: one per module, conducted or served. Run-scoped, so every suite on every
-- worker shares one graph read and at most one conduct. The value is plain data (paths).
cargo.accounts = prova.fixture("prova.cargo.accounts", Scope.Run, function()
  local g, off = graph()
  -- A run-scoped value outlives every Lua state, so its files live in the tree: under the build's
  -- own target directory, in this run's own directory (run_dir), never one another run in this checkout also writes.
  local scratch = run_dir((g and g.target_dir or (prova.root .. "/target")) .. "/prova-cargo")
  fs.remove_all(scratch)
  fs.mkdir(scratch)
  local tool = toolchain()
  local conduct_key = settings.profile .. "\0" .. table.concat(settings.args, "\0")
  local out = { modules = {}, by_dir = {}, off = off, conducted = {}, served = {} }
  local stale = {}
  -- The modules are the members with their own proofs/ (`prova.modules.of`): only they are this
  -- adapter's to conduct. A workspace that keeps a whole-workspace deputy beside a few modules
  -- must not have that workspace conducted twice.
  local has_proofs = {}
  for _, dir in pairs((prova.modules or {}).of or {}) do has_proofs[dir] = true end
  if g then
    for name, mod in pairs(g.modules) do
      out.by_dir[mod.dir] = name
    end
    for name, mod in pairs(g.modules) do
      if not has_proofs[mod.dir] then goto continue end
      local key = prova.conduct_cache.key({ "cargo", name, tool, conduct_key }, mod.paths)
      local filed = prova.conduct_cache.lookup(key)
      if filed then
        local stamped = scratch .. "/" .. name .. ".served.xml"
        junit.merge(filed.files.junit, nil, { reused_from = filed.run_id, out = stamped })
        out.modules[name] = { account = stamped, reused_from = filed.run_id }
        out.served[#out.served + 1] = name
      else
        stale[#stale + 1] = { name = name, key = key }
      end
      ::continue::
    end
  end
  table.sort(out.served)
  table.sort(stale, function(a, b) return a.name < b.name end)
  if off then
    io.stderr:write("prova.cargo: selection off, conducting every module: " .. off .. "\n")
  end
  if off or #stale > 0 then
    -- Selection on, each stale module is named as a package, never the workspace under a filter: a filter picks which
    -- tests RUN, while the packages named pick which test programs are BUILT, and a workspace build makes every
    -- member's, so one stale leaf paid for the whole workspace's test programs (16 min for a one-line edit, 6.5 of them
    -- building test programs no stale module needed). Selection off, the whole workspace, as the audit.
    local argv = { "cargo", "nextest", "run", "--no-fail-fast", "--profile", settings.profile }
    if off then
      table.insert(argv, 4, "--workspace")
    else
      for _, s in ipairs(stale) do
        argv[#argv + 1] = "-p"
        argv[#argv + 1] = s.name
      end
    end
    for _, a in ipairs(settings.args) do argv[#argv + 1] = a end
    local config, store = own_store(g and g.workspace_root or prova.root, scratch)
    table.insert(argv, 4, "--config-file")
    table.insert(argv, 5, config)
    local artifact = store .. "/" .. settings.profile .. "/" .. settings.junit
    fs.remove_all(artifact)
    local opts = { cwd = prova.root, idle_timeout = "600s" }
    for k, v in pairs(settings.run) do opts[k] = v end
    -- Where the host's capacity helper notes a case that never got its slot (junit.capacity): this run's own file, so
    -- a busy host reads as infra by type, never as the change's red (ergon:E/capacity-wait-is-typed-infra).
    local capacity = scratch .. "/capacity-notes.tsv"
    fs.remove_all(capacity)
    local env = {}
    for k, v in pairs(opts.env or {}) do env[k] = v end
    env.PROVA_INFRA_FILE = capacity
    opts.env = env
    -- The two streams apart: a merge appends stderr after all of stdout, so nextest's build error (on
    -- stderr) could never be told from a wrapper's later lines. Each is cut at the wrapper's line on its own.
    opts.merge_stderr = false
    local ran = cargo.conduct(argv, opts, { artifact = artifact, on_no_capacity = function()
      for _, s in ipairs(stale) do junit.load(scratch .. "/" .. s.name .. ".xml") end
    end })
    if not fs.exists(artifact) then
      -- The whole of it, kept beside the run's accounts: the excerpt below is only nextest's last lines.
      local whole_output = scratch .. "/nextest-output.log"
      fs.write(whole_output, "--- stdout\n" .. (ran.stdout or "") .. "\n--- stderr\n" .. (ran.stderr or ""))
      -- Every module this conduct was for has no account: read as such, so a run that expected one (a plant's,
      -- crate::plant) knows its readers judged nothing, whoever they are.
      for _, s in ipairs(stale) do junit.load(scratch .. "/" .. s.name .. ".xml") end
      local own = own_output(ran.stdout) .. "\n" .. own_output(ran.stderr)
      local sign = cargo.host_fault(ran.stdout, ran.stderr)
      if sign then
        prova.infra(string.format("prova.cargo: nextest exited %s and wrote no junit, its output naming the host's "
          .. "%q (so this is no verdict on the change); the whole run's output is %s:\n%s",
          tostring(ran.code), sign, whole_output, tail(own, 60)), { kind = "host" })
      end
      error(string.format("prova.cargo: nextest exited %s and wrote no junit at %s (is junit enabled "
        .. "for profile %q?); the last of nextest's own output (the whole run's is %s):\n%s",
        tostring(ran.code), artifact, settings.profile, whole_output, tail(own, 60)), 0)
    end
    local whole = scratch .. "/conducted.xml"
    fs.write(whole, fs.read(artifact))
    local busy = junit.capacity(whole, capacity, { out = whole })
    if busy > 0 then
      io.stderr:write(string.format("prova.cargo: %d case(s) never had the host's capacity slot, read as infra (%s)\n",
        busy, capacity))
    end
    out.whole = whole
    -- File under the key the NEXT run computes: after this build, whose dep-info now names what
    -- each target embeds (a fresh target directory had none before it).
    local after = graph()
    for _, s in ipairs(stale) do
      local mod = after and after.modules[s.name]
      if mod then s.key = prova.conduct_cache.key({ "cargo", s.name, tool, conduct_key }, mod.paths) end
    end
    for _, s in ipairs(stale) do
      local account = scratch .. "/" .. s.name .. ".xml"
      local n = junit.select(whole, { suites = { s.name }, out = account })
      out.modules[s.name] = { account = account }
      out.conducted[#out.conducted + 1] = s.name
      -- Filed only when every case ran and passed: a red, a skip or an empty account is never
      -- carried (an unfileable run says why on stderr, once, and files nothing).
      local report = junit.load(account)
      if n > 0 and report.passed == report.total then
        local ok, err = pcall(prova.conduct_cache.file, s.key, { junit = account })
        if not ok and not out.unfiled then
          out.unfiled = tostring(err)
          io.stderr:write("prova.cargo: " .. out.unfiled .. "\n")
        end
      end
    end
  end
  io.stderr:write(string.format("prova.cargo: %d module(s) conducted, %d served from the conduct cache\n",
    #out.conducted, #out.served))
  return out
end)

local function module_name(t, accounts)
  local m = t.module
  if not m then
    error("prova.cargo: this proof is in no module's proofs/ (it is in the root's): name one, "
      .. "cargo.verify(t, { module = \"<package>\" })", 3)
  end
  local name = accounts.by_dir[m.dir]
  if not name and accounts.off then
    -- The graph could not be read, so no directory is a member: say why, never blame the module.
    -- An infra cause, by value (prova.infra): the environment can't read the workspace, so the gate
    -- must not bisect it or call it flaky (E m/11669).
    prova.infra("prova.cargo: " .. accounts.off .. "\n(so no workspace member could be read, and " .. m.dir
      .. "'s account is unknown)")
  end
  if not name then
    error("prova.cargo: " .. m.dir .. " is no workspace member's directory", 3)
  end
  return name
end

--- The account of `name` (default: this proof's module) — a junit path, for `junit.load` readers
--- that bind claims to named cases.
function cargo.account(t, name)
  local accounts = t:use(cargo.accounts)
  name = name or module_name(t, accounts)
  local a = accounts.modules[name]
  if not a then
    error("prova.cargo: no account for " .. name .. (accounts.off and (" (" .. accounts.off .. ")") or ""), 2)
  end
  return a.account
end

--- Adopt `opts.module`'s (default: this proof's module's) account: every case ingested, red on any
--- failed one, red on an empty one. Returns the junit report.
function cargo.verify(t, opts)
  opts = opts or {}
  return junit.verify(t, { results = cargo.account(t, opts.module) })
end

return cargo
