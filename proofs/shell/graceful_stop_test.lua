--- A graceful stop: `proc:stop{ grace = "…" }` asks before it kills.
---
--- A bare `proc:stop()` kills the process group outright, which runs nothing of the process: no
--- atexit, no socket removed, no coverage profile written. `grace` sends SIGTERM to the group first
--- and kills whatever is left once the grace passes, so a process that stops on SIGTERM runs its
--- own teardown, and one that ignores it is still gone at the bound (house rule 4).
---
--- Every stop under proof runs inside the SUBJECT (`prova.bin eval`), never the conductor's own
--- process machinery, so an older conductor can't fake the verdict; the broker row signals it from
--- outside with a raw `kill`.

local strays = require("strays")

local function wait_until(cond, seconds)
  for _ = 1, seconds * 10 do
    if cond() then return true end
    shell.run("sleep 0.1")
  end
  return cond()
end

--- Run `body` in the subject, with `MARK` the path a trapping process writes on SIGTERM.
local function subject(mark, body)
  local code = "local MARK = " .. string.format("%q", mark) .. "\n" .. body
  return shell.run({ prova.bin, "eval", code }, { merge_stderr = true, timeout = "30s" })
end

-- A process that stops on SIGTERM, saying so first. It sleeps in short steps so the trap runs
-- promptly: a shell defers a trap until its foreground child returns.
local TRAPS = [[
local p = shell.spawn("trap 'echo stopped > " .. MARK .. "; exit 0' TERM; while :; do sleep 0.1; done")
shell.run("sleep 0.3")
]]

prova.test("a stop with grace lets the process run its own teardown", {
  proves = "SIGTERM reaches the group before any kill, so a process that stops on it runs its teardown: the mark it writes on SIGTERM is there once stop returns",
}, function(t)
  local mark = t:tempdir() .. "/mark"
  local r = subject(mark, TRAPS .. [[
p:stop({ grace = "5s" })
return "stopped"
]])
  t:expect(r.stdout, r.stdout):contains("stopped")
  t:expect(fs.exists(mark), "the process ran its SIGTERM teardown"):is_true()
end)

prova.test("a bare stop still kills outright", {
  proves = "grace is opt-in: a stop with no options kills the group as before, so its teardown never runs and every existing stop is unchanged",
}, function(t)
  local mark = t:tempdir() .. "/mark"
  local r = subject(mark, TRAPS .. [[
p:stop()
return "stopped"
]])
  t:expect(r.stdout, r.stdout):contains("stopped")
  t:expect(fs.exists(mark), "nothing of the process ran"):is_false()
end)

prova.test("a process that ignores SIGTERM is killed when the grace passes", {
  proves = "the grace is a bound, never a hang: a process deaf to SIGTERM is killed as a group once it passes, and stop returns",
}, function(t)
  local token = strays.duration("93.117")
  local r = subject("", [[
local p = shell.spawn("trap '' TERM; sleep ]] .. token .. [[")
shell.run("sleep 0.3")
p:stop({ grace = "400ms" })
return "stopped"
]])
  local swept = wait_until(function() return not strays.alive("sleep", token) end, 3)
  strays.reap("sleep", token)
  t:expect(r.stdout, r.stdout):contains("stopped")
  t:expect(swept, "the deaf process is gone after the grace"):is_true()
end)

prova.test("stop names an option it does not take", {
  proves = "stop takes grace alone; a misspelled option is refused by name rather than read as a bare kill",
}, function(t)
  local r = subject("", [[
local p = shell.spawn("sleep 5")
local ok, err = pcall(function() p:stop({ grce = "1s" }) end)
p:stop()
return ok and "TOOK-IT" or tostring(err)
]])
  t:expect(r.stdout):never():contains("TOOK-IT")
  t:expect(r.stdout):contains("unknown option `grce`")
end)

prova.test("the reference broker removes its socket and exits cleanly on SIGTERM", {
  proves = "a SIGTERMed broker ends as a normal exit, so nothing is left at its address and its atexit runs (an instrumented build writes its coverage); before this it died where it stood",
}, function(t)
  local sock = "/tmp/prova-g-" .. uuid.v4():sub(1, 8) .. ".sock"
  local broker = shell.spawn({ prova.bin, "broker", "--socket", sock, "--offer", "prova-conformance-slot" })
  t:defer(function()
    pcall(function() broker:stop() end)
    pcall(function() fs.remove_all(sock) end)
  end)
  t:expect(wait_until(function() return fs.exists(sock) end, 15), "the broker bound its socket"):is_true()
  shell.run("kill -TERM " .. broker.pid)
  local code = broker:wait()
  t:expect(code, "a normal exit, not a death by signal"):equals(0)
  t:expect(fs.exists(sock), "its socket is removed"):is_false()
end)

prova.test("a broker stopped the instant its socket is bound still ends as a normal exit", {
  proves = "the stop hook is armed before the socket is bound, so a broker whose address exists is always stoppable as a normal exit: Horai's sweep of prova 5a528f473ceb (12-06) saw the row above end by signal when SIGTERM landed between bind and arm (product-race). PROVA_PROOF_BROKER_BIND_PAUSE_MS holds the broker right after its bind, so the gap is there every time",
}, function(t)
  local sock = "/tmp/prova-g-" .. uuid.v4():sub(1, 8) .. ".sock"
  local broker = shell.spawn({ prova.bin, "broker", "--socket", sock, "--offer", "prova-conformance-slot" },
    { env = { PROVA_PROOF_BROKER_BIND_PAUSE_MS = "2000" } })
  t:defer(function()
    pcall(function() broker:stop() end)
    pcall(function() fs.remove_all(sock) end)
  end)
  t:expect(wait_until(function() return fs.exists(sock) end, 15), "the broker bound its socket"):is_true()
  shell.run("kill -TERM " .. broker.pid)
  local code = broker:wait()
  t:expect(code, "a normal exit, not a death by signal"):equals(0)
  t:expect(fs.exists(sock), "its socket is removed"):is_false()
end)
