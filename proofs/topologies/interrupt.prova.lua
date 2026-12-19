--- An interrupted inhabited verb takes its environment with it
--- (docs/design/agent-ergonomics.md#interrupt-leaves-nothing-behind).
---
--- The shape of it. `prova start`'s child is deliberately in its own process group and
--- deliberately unleased — that is what "detached" means, and it is why `prova down` is its reaper
--- (verifiers.md#detached-topologies-hold-no-lease). Both facts are right, and together they meant
--- nothing at all reaped a holder whose supervisor was interrupted: `start` died of the Ctrl-C, the
--- `prova up` it spawned kept provisioning, and containers arrived with nobody left to report them.
--- Before registration there is not even a run-state record, so `prova down` answered "not running"
--- while the stack came up anyway. (`prova watch` had the same hole one layer down and was removed
--- rather than fixed — it had never re-applied, and nobody had ever used it.)
---
--- The marker is a FILE the factory writes and its teardown removes — deliberately not a spawned
--- process, which the conduct lease sweeps even on a death that runs no teardown
--- (verifiers.md#conduct-lease-survives-prova-death). A container is not in the holder's process
--- group either, so only the teardown actually running can release it: the file is the honest proxy,
--- and with a process marker these proofs pass against a kill that leaves every container behind.
---
--- Unix-gated, matching the claim: the graceful stop is a SIGTERM the holder handles, and Windows
--- has no signal that makes a detached holder run its teardown.

--- A package whose factory creates a "resource" (a file), defers releasing it, then hangs well past
--- any interrupt we will send — so every interrupt below lands mid-provision, which is the case
--- that used to orphan. `settle` makes the RELEASE slow too, for the case where a second interrupt
--- arrives while the holder is still working.
local function hanging_package(root, name, settle)
  fs.mkdir(root .. "/proofs")
  fs.mkdir(root .. "/plugins")
  fs.write(root .. "/proofs/a_test.lua",
    'prova.test("the suite runs", function(t) t:expect(1):equals(1) end)\n')
  fs.write(root .. "/plugins/slow.lua", [[
local M = {}
function M.slow(ctx)
  fs.write("]] .. root .. [[/created.txt", "the resource exists\n")
  ctx:defer(function()
    fs.write("]] .. root .. [[/releasing.txt", "the release began\n")
    shell.run("sleep ]] .. (settle or 0) .. [[")
    fs.write("]] .. root .. [[/released.txt", "torn down\n")
  end)
  shell.run("sleep 30")            -- never reaches registration on its own
  return { svc = { url = "http://127.0.0.1:19996" } }
end
return M
]])
  fs.write(root .. "/prova.toml", table.concat({
    '[run]', 'proofs = ["proofs"]', '',
    '[dependencies]', 'slow = "plugins/slow.lua"', '',
    '[topologies]', name .. ' = { package = "slow", factory = "slow" }',
  }, "\n"))
end

--- Topology names of this run's own (`strays.name`): the holder's argv carries it, so the probe and
--- the reap see this run's holder, never another prova's running the same proof on the host (prova red
--- at 0325818f and 0f2d1687).
local strays = require("strays")

--- A factory that creates its resource, then runs on without yielding for `busy` seconds before its
--- first await: the window in which a holder that listens only once polled has no listener yet.
local function busy_package(root, name, busy)
  fs.mkdir(root .. "/proofs")
  fs.mkdir(root .. "/plugins")
  fs.write(root .. "/proofs/a_test.lua",
    'prova.test("the suite runs", function(t) t:expect(1):equals(1) end)\n')
  fs.write(root .. "/plugins/busy.lua", [[
local M = {}
function M.busy(ctx)
  ctx:defer(function()
    fs.write("]] .. root .. [[/released.txt", "torn down\n")
  end)
  fs.write("]] .. root .. [[/created.txt", "the resource exists\n")
  local until_at = os.time() + ]] .. busy .. [[

  while os.time() < until_at do fs.exists("]] .. root .. [[/created.txt") end
  shell.run("sleep 30")
  return { svc = { url = "http://127.0.0.1:19996" } }
end
return M
]])
  fs.write(root .. "/prova.toml", table.concat({
    '[run]', 'proofs = ["proofs"]', '',
    '[dependencies]', 'busy = "plugins/busy.lua"', '',
    '[topologies]', name .. ' = { package = "busy", factory = "busy" }',
  }, "\n"))
end

--- A factory whose release fails: it creates its resource, then waits, and its deferred release errors.
local function failing_release_package(root, name)
  fs.mkdir(root .. "/proofs")
  fs.mkdir(root .. "/plugins")
  fs.write(root .. "/proofs/a_test.lua",
    'prova.test("the suite runs", function(t) t:expect(1):equals(1) end)\n')
  fs.write(root .. "/plugins/stuck.lua", [[
local M = {}
function M.stuck(ctx)
  ctx:defer(function()
    error("the resource refused to go")
  end)
  fs.write("]] .. root .. [[/created.txt", "the resource exists\n")
  shell.run("sleep 30")
  return { svc = { url = "http://127.0.0.1:19995" } }
end
return M
]])
  fs.write(root .. "/prova.toml", table.concat({
    '[run]', 'proofs = ["proofs"]', '',
    '[dependencies]', 'stuck = "plugins/stuck.lua"', '',
    '[topologies]', name .. ' = { package = "stuck", factory = "stuck" }',
  }, "\n"))
end

local function wait_until(cond, seconds)
  for _ = 1, seconds * 10 do
    if cond() then return true end
    shell.run("sleep 0.1")
  end
  return cond()
end

--- Is this run's holder for `name` still running?
local function holder_alive(name)
  return strays.alive("prova up", name)
end

--- Whether the holder exits within `seconds`. `released.txt` is written INSIDE the holder's teardown,
--- so it exists a moment before the holder exits: reading `holder_alive` the instant it appears raced
--- the exit (red in a sweep of 4c22047, E 2026-11-15). The exit is the event, so wait on it, bounded.
local function holder_exits(name, seconds)
  return wait_until(function() return not holder_alive(name) end, seconds)
end

--- What the holder `name` left to read, asked only on a miss (D m/56075: a message is an argument, so on a green run
--- it is built before the assertion is judged, and its own bound could fail a row that passed): its processes first,
--- since the search can outlast them, then the tail of its log (under `PROVA_VAR_DIR` where a gate sets one, else in the
--- package). A miss that names neither can't be told from a slow host, a holder that died before its teardown, or a
--- teardown that hangs (Herald's gate of d67c27b, 2026-11-30 05:29Z).
local function holder_said(root, name)
  --- One look, bounded; a look that outlasts its bound says so, and never hides the miss it was asked about.
  local function look(script, ...)
    local ok, ran = pcall(shell.run, { "sh", "-c", script, "sh", ... }, { merge_stderr = true, timeout = "20s" })
    return ok and ran.stdout or ("(not read: " .. tostring(ran) .. ")\n")
  end
  local processes = look('ps -axo pid,ppid,etime,stat,command | grep -F -- "$1" | grep -v grep', name)
  local var = os.getenv("PROVA_VAR_DIR") or (root .. "/.prova/var")
  local log = look('find "$2" "$3" -path "*/running/$1.log" -exec tail -n 20 {} + 2>/dev/null | sort -u', name, var,
    root .. "/.prova/var")
  return "\nwhat the holder left:\n" .. processes .. log
end

prova.test("Ctrl-C on `prova start` stops the holder instead of orphaning it", {
  requires = { "unix" },
  covers = "docs/design/agent-ergonomics.md#interrupt-leaves-nothing-behind",
  proves = "the supervisor is the ONLY thing that can hear the interrupt — the holder sits in its own process group precisely so the terminal cannot reach it — so a `start` that simply died left a provisioning holder with no record, no supervisor and no reaper: `prova down` said `not running` while the containers kept arriving, and the operator's only remaining tool was `docker ps`",
}, function(t)
  local root = t:tempdir("start") .. "/pkg"
  local name = strays.name("interrupted")
  hanging_package(root, name)

  local proc = shell.spawn({ prova.bin, "start", name }, { cwd = root })
  t:defer(function()
    shell.run({ prova.bin, "down", name }, { cwd = root, merge_stderr = true, timeout = "60s" })
    strays.reap("prova up", name)
  end)

  t:expect(wait_until(function() return fs.exists(root .. "/created.txt") end, 60),
    "the factory got far enough to create the resource"):is_true()
  shell.run("kill -INT " .. proc.pid)

  t:expect(proc:wait(), "start reports the interrupt rather than a success it did not have")
    :equals(130)
  t:expect(proc:output(), "…and says what it did about it"):contains("interrupted")
  t:expect(proc:output(), "…and, the holder having torn down, that what it created was released")
    :contains("was released")
  local ran = wait_until(function() return fs.exists(root .. "/released.txt") end, 60)
  t:expect(ran, "the holder ran its teardown, so what it created was released"
    .. (ran and "" or ":\n" .. proc:output() .. holder_said(root, name))):is_true()
  local gone = holder_exits(name, 30)
  t:expect(gone, "no holder outlived the interrupted start" .. (gone and "" or holder_said(root, name))):is_true()

  -- And nothing is left claiming to be up: a stale record is its own kind of leak, because the
  -- next `start` refuses on it.
  local ps = shell.run({ prova.bin, "ps" }, { cwd = root, merge_stderr = true, timeout = "30s" })
  t:expect(ps.stdout, "no record survives the interrupt"):contains("no topologies running")
end)

prova.test("a second Ctrl-C stops the WAITING, never the holder mid-release", {
  requires = { "unix" },
  covers = "docs/design/agent-ergonomics.md#interrupt-leaves-nothing-behind",
  proves = "the tempting reading of an impatient second interrupt is `kill it already`, and obeying that is how containers get stranded: the holder is at that moment RUNNING the teardown that releases them, so killing it is the one action guaranteed to leave the mess behind. Stepping back instead costs the user nothing — the release finishes on its own — and the line must name the pid and the log rather than `prova ps`/`prova down`, which have no record to find this early",
}, function(t)
  local root = t:tempdir("second") .. "/pkg"
  local name = strays.name("lingering")
  hanging_package(root, name, 6)

  local proc = shell.spawn({ prova.bin, "start", name }, { cwd = root })
  t:defer(function()
    strays.reap("prova up", name)
  end)

  t:expect(wait_until(function() return fs.exists(root .. "/created.txt") end, 60),
    "the factory created its resource"):is_true()
  shell.run("kill -INT " .. proc.pid)
  -- The second interrupt must land while the holder is RELEASING: wait for the release to say it
  -- began, never a timed guess (a loaded host took longer than the 1 s this once slept).
  local releasing = wait_until(function() return fs.exists(root .. "/releasing.txt") end, 60)
  t:expect(releasing, "the holder began its slow release"
    .. (releasing and "" or ":\n" .. proc:output() .. holder_said(root, name))):is_true()
  shell.run("kill -INT " .. proc.pid)

  t:expect(proc:wait(), "the second interrupt ends the WAIT"):equals(130)
  t:expect(proc:output(), "…saying the holder was left to finish, not killed")
    :contains("still releasing")
  -- The proof that stepping back was right: nothing intervened, and the release completed anyway.
  t:expect(wait_until(function() return fs.exists(root .. "/released.txt") end, 60),
    "the holder finished releasing on its own"):is_true()
  t:expect(holder_exits(name, 30), "…and then exited"):is_true()
end)

prova.test("a stop that lands before the holder's factory first yields still releases", {
  requires = { "unix" },
  covers = "docs/design/agent-ergonomics.md#interrupt-leaves-nothing-behind",
  proves = "the holder races provisioning against its stop listener; made only when first polled, the listener did not exist while a factory polled first ran its opening steps, so a stop there killed the holder by default disposition and what it had created was never released",
}, function(t)
  local root = t:tempdir("early") .. "/pkg"
  local name = strays.name("early")
  busy_package(root, name, 5)

  local proc = shell.spawn({ prova.bin, "start", name }, { cwd = root })
  t:defer(function()
    strays.reap("prova up", name)
  end)

  t:expect(wait_until(function() return fs.exists(root .. "/created.txt") end, 60),
    "the factory created its resource"):is_true()
  shell.run("kill -INT " .. proc.pid)
  t:expect(proc:wait(), "start reports the interrupt"):equals(130)
  local released = wait_until(function() return fs.exists(root .. "/released.txt") end, 60)
  t:expect(released, "the stop was heard, and the holder released what it created"
    .. (released and "" or ":\n" .. proc:output() .. holder_said(root, name))):is_true()
end)

prova.test("an interrupted start says released only when the holder said it tore down", {
  requires = { "unix" },
  covers = "docs/design/agent-ergonomics.md#interrupt-leaves-nothing-behind",
  proves = "start's outcome line is the user's only answer to `what happened to my environment`; it took any exit of the holder for a clean release, so a teardown that failed (or a holder that died by the signal) was reported as released, and what survived went unlooked for",
}, function(t)
  local root = t:tempdir("unclean") .. "/pkg"
  local name = strays.name("unclean")
  failing_release_package(root, name)

  local proc = shell.spawn({ prova.bin, "start", name }, { cwd = root })
  t:defer(function()
    strays.reap("prova up", name)
  end)

  t:expect(wait_until(function() return fs.exists(root .. "/created.txt") end, 60),
    "the factory created its resource"):is_true()
  shell.run("kill -INT " .. proc.pid)
  t:expect(proc:wait(), "start reports the interrupt"):equals(130)
  local said = proc:output()
  t:expect(said, "a failed release is never said to be released"):never():contains("was released")
  t:expect(said, "…it is said, with what may survive"):contains("did not release cleanly")
end)
