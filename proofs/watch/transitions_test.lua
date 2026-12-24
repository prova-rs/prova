--- watch: a status file driven through scripted states, judged as a sequence (docs/design/watch.md).

local DOC = "docs/design/watch.md"

--- A shell script that writes each state to `path` in turn, `pause` seconds apart. A state is written
--- whole (to a temp file, then renamed), unless it is `{ torn = "<prefix>" }`: then the prefix lands
--- in place first, as a non-atomic writer leaves it, and the whole state after.
local function drive(path, states, pause)
  local lines = { "set -e" }
  for _, st in ipairs(states) do
    lines[#lines + 1] = "sleep " .. (pause or "0.3")
    if type(st) == "table" and st.torn then
      lines[#lines + 1] = string.format("printf '%%s' %q > %q", st.torn, path)
      lines[#lines + 1] = "sleep 0.3"
      st = st.whole
    end
    lines[#lines + 1] = string.format("printf '%%s' %q > %q.tmp && mv %q.tmp %q", st, path, path, path)
  end
  return shell.spawn({ "sh", "-c", table.concat(lines, "\n") })
end

local function phase(p, node)
  return json.encode({ phase = p, node = node or "n1" })
end

local function watched(t, path, opts)
  opts = opts or {}
  return watch.file(t, path, {
    every = opts.every or "50ms",
    read = function(bytes) return json.decode(bytes).phase end,
  })
end

local ORDER = { watch.absent, "Pending", "Running", "Ready" }

prova.test("the right order settles, and the sequence reads back", { covers = DOC .. "#watch-judges-the-sequence" }, function(t)
  local path = t:tempdir("w") .. "/status.json"
  local w = watched(t, path)
  local proc = drive(path, { phase("Pending"), phase("ContainerCreating"), phase("Running"), phase("Ready") })
  t:defer(function() proc:stop() end)
  proc:wait() -- every state written before judging: a loaded host's slow start never eats the bound
  local v = w:transitions(t, { expect = ORDER, within = "10s" })
  local seen = {}
  for _, s in ipairs(v.states) do seen[#seen + 1] = s.state == watch.absent and "absent" or s.state end
  t:expect(table.concat(seen, " > ")):equals("absent > Pending > ContainerCreating > Running > Ready")
end)

prova.test("a state that comes back is out of order", { covers = DOC .. "#watch-judges-the-sequence" }, function(t)
  local path = t:tempdir("w") .. "/status.json"
  local w = watched(t, path)
  local proc = drive(path, { phase("Pending"), phase("Running"), phase("Pending"), phase("Ready") })
  t:defer(function() proc:stop() end)
  proc:wait() -- every state written before judging: a loaded host's slow start never eats the bound
  local v = w:verdict({ expect = ORDER, within = "10s" })
  t:expect(v.outcome, v.message):equals("out of order")
  t:expect(v.message):contains('"Pending" came back')
end)

prova.test("a skipped state is not observed, naming the measured gap", { covers = DOC .. "#watch-judges-the-sequence" }, function(t)
  local path = t:tempdir("w") .. "/status.json"
  local w = watched(t, path)
  local proc = drive(path, { phase("Pending"), phase("Ready") })
  t:defer(function() proc:stop() end)
  proc:wait() -- every state written before judging: a loaded host's slow start never eats the bound
  local v = w:verdict({ expect = ORDER, within = "10s" })
  t:expect(v.outcome, v.message):equals("not observed")
  t:expect(v.message):contains('"Running" was never seen, between "Pending" and "Ready"')
  t:expect(v.message):matches("samples around it were %d+ms apart")
end)

prova.test("a forbidden state is red though it settles", { covers = DOC .. "#watch-judges-the-sequence" }, function(t)
  local path = t:tempdir("w") .. "/status.json"
  local w = watched(t, path)
  local proc = drive(path, { phase("Pending"), phase("Failed"), phase("Running"), phase("Ready") })
  t:defer(function() proc:stop() end)
  proc:wait() -- every state written before judging: a loaded host's slow start never eats the bound
  local v = w:verdict({ expect = ORDER, forbid = { "Failed" }, within = "10s" })
  t:expect(v.outcome, v.message):equals("forbidden")
end)

prova.test("an invariant broken at one state is named with it", { covers = DOC .. "#watch-judges-the-sequence" }, function(t)
  local path = t:tempdir("w") .. "/status.json"
  local w = watched(t, path)
  local proc = drive(path, { phase("Pending"), phase("Running", json.null), phase("Ready") })
  t:defer(function() proc:stop() end)
  proc:wait() -- every state written before judging: a loaded host's slow start never eats the bound
  local v = w:verdict({
    expect = ORDER, within = "10s",
    invariant = function(_, bytes) return json.decode(bytes).node ~= nil end,
  })
  t:expect(v.outcome, v.message):equals("invariant broken")
  t:expect(v.message):contains('in state "Running"')
end)

prova.test("no settle within the bound is not settled, naming the last state", { covers = DOC .. "#watch-judges-the-sequence" }, function(t)
  -- `within` counts from the watch's start, so a writer process that a loaded host starts late eats it: a scripted
  -- source reaches Running by its third read, held by no process and no sleep.
  local script = { watch.absent, "Pending", "Running" }
  local n = 0
  local w = watch.source(t, function()
    n = math.min(n + 1, #script)
    return script[n]
  end, { every = "50ms" })
  local v = w:verdict({ expect = ORDER, within = "1500ms" })
  t:expect(v.outcome, v.message):equals("not settled")
  t:expect(v.message):contains('the last state seen was "Running"')
end)

prova.test("a read bounded past the whole watch is refused, naming both", { covers = DOC .. "#watch-judges-the-sequence" }, function(t)
  local path = t:tempdir("w") .. "/status.json"
  local w = watch.file(t, path, { every = "50ms", timeout = "1500ms", read = function(b) return json.decode(b).phase end })
  local ok, err = pcall(function() return w:verdict({ expect = ORDER, within = "1s" }) end)
  t:expect(ok):equals(false)
  t:expect(tostring(err)):contains("a read's `timeout` (1500ms) is longer than `within` (1000ms)")
  local fine = watch.file(t, path, { every = "50ms", timeout = "100ms", read = function(b) return json.decode(b).phase end })
  t:expect(fine:verdict({ expect = { watch.absent }, within = "200ms" }).outcome):equals("settled")
end)

prova.test("a failed transition reaches the test as red", { covers = DOC .. "#watch-judges-the-sequence" }, function(t)
  local dir = t:tempdir("child")
  fs.write(dir .. "/prova.toml", '[run]\nproofs = ["."]\n')
  fs.write(dir .. "/w_test.lua", string.format([[
prova.test("skips", function(t)
  local w = watch.file(t, %q, { every = "50ms", read = function(b) return json.decode(b).phase end })
  local proc = shell.spawn({ "sh", "-c", "sleep 0.3; printf '{\"phase\":\"Ready\"}' > %s" })
  t:defer(function() proc:stop() end)
  proc:wait()
  w:transitions(t, { expect = { watch.absent, "Pending", "Ready" }, within = "5s" })
end)
]], dir .. "/s.json", dir .. "/s.json"))
  local r = shell.run({ prova.bin, dir .. "/w_test.lua" }, { cwd = dir, merge_stderr = true, check = false })
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):contains("not observed")
  t:expect(r.stdout):contains('expected "settled", got "not observed"')
end)

prova.test("the first sample is taken before watch returns", { covers = DOC .. "#watch-first-sample-before-the-drive" }, function(t)
  local path = t:tempdir("w") .. "/status.json"
  fs.write(path, phase("Pending"))
  local w = watched(t, path, { every = "1s" })
  fs.write(path, phase("Running"))     -- no yield between: only a sample taken inside watch.file sees Pending
  local v = w:verdict({ expect = { "Pending" }, settles = "Pending", within = "100ms" })
  t:expect(v.states[1].state):equals("Pending")
end)

prova.test("a torn write is unread, never a broken invariant or an absent state", { covers = DOC .. "#watch-unread-is-not-absent" }, function(t)
  local path = t:tempdir("w") .. "/status.json"
  local w = watched(t, path)
  local proc = drive(path, { phase("Pending"), { torn = '{"phase":"Run', whole = phase("Running") }, phase("Ready") })
  t:defer(function() proc:stop() end)
  proc:wait() -- every state written before judging: a loaded host's slow start never eats the bound
  local v = w:verdict({
    expect = ORDER, within = "10s",
    invariant = function(_, bytes) return json.decode(bytes).node ~= nil end,
  })
  t:expect(v.outcome, v.message):equals("settled")
  local unread = 0
  for _, s in ipairs(v.states) do unread = unread + s.unread end
  t:expect(unread, "the torn read was counted unread"):gte(1)
end)

prova.test("a state missed beside an unread read is said as unread, not skipped", { covers = DOC .. "#watch-unread-is-not-absent" }, function(t)
  -- A source whose third read hangs past its bound while the system passes through Running.
  local script = { "Pending", "Pending", "hang", "Ready", "Ready", "Ready", "Ready", "Ready" }
  local n = 0
  local w = watch.source(t, function()
    n = math.min(n + 1, #script)
    if script[n] == "hang" then prova.sleep("500ms") end
    return script[n]
  end, { every = "50ms", timeout = "100ms" })
  local v = w:verdict({ expect = { "Pending", "Running", "Ready" }, within = "5s" })
  t:expect(v.outcome, v.message):equals("not observed")
  t:expect(v.message):contains("unread, not skipped")
  t:expect(v.message, "an unread read is never absent"):never():contains("absent")
  -- The gap is measured, never `every` (50ms): the hung read, cut at its 100ms bound, held them apart longer.
  local gap = tonumber(v.message:match("samples around it were (%d+)ms apart"))
  t:expect(gap, v.message):gte(90)
end)

prova.test("an invariant that raises is broken, saying why", { covers = DOC .. "#watch-judges-the-sequence" }, function(t)
  local path = t:tempdir("w") .. "/status.json"
  local w = watched(t, path)
  local proc = drive(path, { phase("Pending"), phase("Running", json.null), phase("Ready") })
  t:defer(function() proc:stop() end)
  proc:wait() -- every state written before judging: a loaded host's slow start never eats the bound
  local v = w:verdict({
    expect = ORDER, within = "10s",
    invariant = function(_, bytes) assert(json.decode(bytes).node, "the config names no node") return true end,
  })
  t:expect(v.outcome, v.message):equals("invariant broken")
  t:expect(v.message):contains("the config names no node")
end)

prova.test("leaving the settled state within holds did not hold", { covers = DOC .. "#watch-settled-must-hold" }, function(t)
  local path = t:tempdir("w") .. "/status.json"
  local w = watched(t, path)
  local proc = drive(path, { phase("Pending"), phase("Running"), phase("Ready"), phase("Running") })
  t:defer(function() proc:stop() end)
  proc:wait() -- every state written before judging: a loaded host's slow start never eats the bound
  local v = w:verdict({ expect = ORDER, within = "10s", holds = "2s" })
  t:expect(v.outcome, v.message):equals("did not hold")
  t:expect(v.message):contains('settled in "Ready", then left for "Running"')
end)
