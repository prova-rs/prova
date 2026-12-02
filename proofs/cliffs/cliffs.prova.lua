--- Skip cliffs, black-box: a proof skipped in every run for longer than `[cliffs] skipped_after` is
--- said by name at the end of a run and in `prova owed` — a skip is no verdict, and a compat claim
--- never judged must be visible (ergon:E/prova-skipped-forever-said).
---
--- Time is injected through the kept fold (`.prova/var/last-skips.json`): a proof seeds a streak that
--- began hours ago instead of waiting for one to. The fold's own rows (ran once, too short, one run)
--- are the unit tests in prova-core's `cliffs` module.

local NODE = "compat_test › an older build upgrades in place"

--- A package with one proof that skips (or runs, when `runs` is set) and a one-hour window.
local function package(ctx, runs)
  local pkg = ctx:tempdir() .. "/pkg"
  fs.mkdir(pkg .. "/proofs")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[cliffs]\nskipped_after = "1h"\n')
  local body = runs and "t:expect(1):equals(1)" or 't:skip("no previous build handed in")'
  fs.write(pkg .. "/proofs/compat_test.lua", string.format(
    'prova.test("an older build upgrades in place", function(t) %s end)\n', body))
  return pkg
end

--- Seed the fold: the node has skipped `runs` runs, the first `hours` ago, the last half an hour ago.
local function seed(pkg, hours, runs)
  local now_ms = os.time() * 1000
  local since = now_ms - hours * 3600 * 1000
  fs.mkdir(pkg .. "/.prova/var")
  fs.write(pkg .. "/.prova/var/last-skips.json", json.encode({
    schema = 1,
    nodes = { [NODE] = { since_ms = since, last_ms = now_ms - 1800 * 1000, runs = runs, reason = "an older reason" } },
  }))
  return os.date("!%Y-%m-%dT%H:%M:%SZ", since // 1000)
end

local function run(pkg, args)
  return shell.run(prova.bin .. " " .. (args or ""), { cwd = pkg, env = { PROVA_VAR_DIR = "" }, merge_stderr = true })
end

prova.test("a proof skipped in every run past the window is said with its date, its runs and its latest reason", function(t)
  local pkg = package(t)
  local since = seed(pkg, 3, 4)
  local r = run(pkg)
  t:expect(r.code, "a cliff is attention, never a red:\n" .. r.stdout):equals(0)
  local said = NODE .. " never ran since " .. since .. " (5 runs skipped): no previous build handed in"
  t:expect(r.stdout, "the end of the run says it"):contains("CLIFF  " .. said)
  t:expect(r.stdout):contains("1 proof skipped in every run for 1h or more")
  local owed = run(pkg, "owed")
  t:expect(owed.stdout, "and `prova owed` lists it"):contains("CLIFF     " .. said)
  t:expect(owed.stdout):contains("1 owed")
end)

prova.test("a proof that runs ends its streak: nothing is said", function(t)
  local pkg = package(t, true)
  seed(pkg, 3, 4)
  local r = run(pkg)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):never():contains("CLIFF")
  t:expect(run(pkg, "owed").stdout):never():contains("CLIFF")
end)

prova.test("a fresh skip, however often run, is not a cliff until the window has passed", function(t)
  local pkg = package(t)
  run(pkg)
  local r = run(pkg)
  t:expect(r.stdout, "two runs a moment apart"):never():contains("CLIFF")
  local kept = json.decode(fs.read(pkg .. "/.prova/var/last-skips.json"))
  t:expect(kept.nodes[NODE].runs, "the fold kept both runs"):equals(2)
end)

prova.test("a window that is not a duration is refused by name", function(t)
  local pkg = package(t)
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[cliffs]\nskipped_after = "soon"\n')
  local r = run(pkg)
  t:expect(r.code, "a config error:\n" .. r.stdout):equals(78)
  t:expect(r.stdout):contains("cliffs.skipped_after")
end)

--- L's should (an observation that doesn't land is silent): a fold that cannot be kept or read is said
--- once, by name, and that run claims no cliff from it — a lost put leaves the streak of a node that
--- just ran open, and a record read as empty is history that never happened. Either would make a
--- cliff line untrustworthy.

local function count(s, needle)
  local n, at = 0, 1
  while true do
    local i = s:find(needle, at, true)
    if not i then return n end
    n, at = n + 1, i + #needle
  end
end

prova.test("a fold that cannot be kept is said once with its store and error, and no cliff is claimed from the stale one", function(t)
  -- The proof RUNS this time, so the kept streak (old enough to be a cliff) must end; a put that fails
  -- leaves it on disk, and saying a cliff from it would be the false "never ran since".
  local pkg = package(t, true)
  seed(pkg, 3, 4)
  local kept = pkg .. "/.prova/var/last-skips.json"
  shell.run({ "chmod", "0444", kept })
  t:defer(function() shell.run({ "chmod", "0644", kept }) end)
  local r = run(pkg)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(count(r.stdout, "could not keep the skip fold"), "said once:\n" .. r.stdout):equals(1)
  t:expect(r.stdout, "naming the store"):contains(kept)
  t:expect(r.stdout, "and its error"):matches("[Pp]ermission denied")
  t:expect(r.stdout, "no cliff from a stale fold"):never():contains("CLIFF")
  t:expect(r.stdout):contains("cliffs unread:")
end)

prova.test("a fold that does not parse is said once by name, and no cliff is claimed that run", function(t)
  local pkg = package(t)
  seed(pkg, 3, 4)
  local kept = pkg .. "/.prova/var/last-skips.json"
  fs.write(kept, '{"schema": 1, "nodes": {')
  local r = run(pkg)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(count(r.stdout, "could not read the skip fold"), "said once:\n" .. r.stdout):equals(1)
  t:expect(r.stdout, "naming it"):contains(kept)
  t:expect(r.stdout):never():contains("CLIFF")
  t:expect(r.stdout):contains("cliffs unread:")
  -- A torn fold starts over: the next run reads its own, and says nothing about the lost history.
  local again = run(pkg)
  t:expect(again.stdout, "healed:\n" .. again.stdout):never():contains("skip fold")
  t:expect(again.stdout):never():contains("cliffs unread")
end)

prova.test("a fold of another schema is said by name, left as it is, and read by neither the run nor owed", function(t)
  local pkg = package(t)
  seed(pkg, 3, 4)
  local kept = pkg .. "/.prova/var/last-skips.json"
  local foreign = fs.read(kept):gsub('"schema":%s*1', '"schema":99')
  fs.write(kept, foreign)
  local r = run(pkg)
  t:expect(count(r.stdout, "could not read the skip fold"), "said once:\n" .. r.stdout):equals(1)
  t:expect(r.stdout):contains("schema 99")
  t:expect(r.stdout):never():contains("CLIFF")
  t:expect(fs.read(kept), "another schema's record is not ours to overwrite"):equals(foreign)
  local owed = run(pkg, "owed")
  t:expect(owed.stdout, "owed says it too:\n" .. owed.stdout):contains("cliffs unread:")
  t:expect(owed.stdout):never():contains("CLIFF ")
end)

prova.test("a fold the store fails to read is said, left byte for byte, and no cliff is claimed from it", function(t)
  -- L m/64037: a read that fails (today's AIML EINTR, here a refused open) hasn't shown the bytes are bad, so it
  -- is never "start over": that put would overwrite good history (rule 5). Red before: the fold was rewritten.
  local pkg = package(t)
  seed(pkg, 3, 4)
  local kept = pkg .. "/.prova/var/last-skips.json"
  local before = fs.read(kept)
  shell.run({ "chmod", "0000", kept })
  t:defer(function() shell.run({ "chmod", "0644", kept }) end)
  local r = run(pkg)
  shell.run({ "chmod", "0644", kept })
  t:expect(count(r.stdout, "could not read the skip fold"), "said once:\n" .. r.stdout):equals(1)
  t:expect(r.stdout, "left, never started over"):contains("left as it is")
  t:expect(r.stdout):never():contains("starts over")
  t:expect(r.stdout, "no cliff from a fold it couldn't read"):never():contains("CLIFF")
  t:expect(r.stdout):contains("cliffs unread:")
  t:expect(fs.read(kept), "the kept history is byte for byte what it was"):equals(before)
end)
