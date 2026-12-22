--- A topology holder leaves with its claim (docs/design/agent-ergonomics.md#a-holder-leaves-with-its-claim).
---
--- The field report: two `prova up` holders on one host, one 34 hours old and one four days, each
--- reparented to launchd and each sitting in a project directory that no longer existed. Their starters
--- were tests whose drop guard runs `prova down`, and a test killed at its bound runs no drop. A holder
--- that only a signal could stop then had nothing left to signal it. The run record is the claim, so
--- the holder reads it: a record gone takes the holder, and its teardown, with it.
---
--- Resourceless: the factory holds nothing but a deferred marker, so the proof needs no docker.

local function wait_until(cond, seconds)
  for _ = 1, seconds * 10 do
    if cond() then return true end
    shell.run("sleep 0.1")
  end
  return cond()
end

local function package(root, marker)
  fs.mkdir(root .. "/proofs")
  fs.mkdir(root .. "/plugins")
  fs.write(root .. "/proofs/a_test.lua",
    'prova.test("the suite runs", function(t) t:expect(1):equals(1) end)\n')
  fs.write(root .. "/plugins/kitchen.lua", [[
local M = {}
function M.held(ctx)
  ctx:defer(function() shell.run({ "touch", "]] .. marker .. [[" }) end)
  return { svc = { url = "http://127.0.0.1:19996" } }
end
return M
]])
  fs.write(root .. "/prova.toml", [[
[run]
proofs = ["proofs"]

[dependencies]
kitchen = "plugins/kitchen.lua"

[topologies]
held = { package = "kitchen", factory = "held" }
]])
end

prova.test("a holder whose run record is gone tears down and exits", {
  requires = { "unix" },
  covers = "docs/design/agent-ergonomics.md#a-holder-leaves-with-its-claim",
  proves = "a holder stopped only by a signal outlived every starter killed before its teardown ran, holding its topology for days in a deleted project; its claim gone is now its cue to release",
}, function(t)
  local dir = t:tempdir("claim")
  local root, marker = dir .. "/pkg", dir .. "/released"
  package(root, marker)
  local record = root .. "/.prova/var/running/held.json"

  local r = shell.run({ prova.bin, "start", "held" }, { cwd = root, merge_stderr = true, timeout = "120s" })
  t:expect(r.code, r.stdout):equals(0)
  local pid = tostring(json.decode(fs.read(record)).pid)
  t:defer(function()
    -- Only the pid this proof started, and only while it is still a prova (rule 16).
    local alive = shell.run({ "ps", "-p", pid, "-o", "comm=" }, { merge_stderr = true })
    if alive.code == 0 and alive.stdout:find("prova", 1, true) then
      shell.run({ "kill", pid }, { merge_stderr = true })
    end
  end)

  fs.remove_all(record)

  t:expect(wait_until(function() return fs.exists(marker) end, 30),
    "the holder ran its teardown once its record was gone"):is_true()
  t:expect(wait_until(function() return shell.run({ "ps", "-p", pid }, { merge_stderr = true }).code ~= 0 end, 10),
    "…and exited"):is_true()
  t:expect(fs.read(root .. "/.prova/var/running/held.log"), "the log says why it left")
    :contains("released: its run record is gone")
end)

prova.test("a holder whose record names another holder leaves it that record and its resources", {
  requires = { "unix" },
  covers = "docs/design/agent-ergonomics.md#a-holder-leaves-with-its-claim",
  proves = "a holder that tore down on another holder's claim, and removed its record, took that holder down too: a factory names what it makes after its topology, and the other holder reads its record gone as its own claim gone",
}, function(t)
  local dir = t:tempdir("yield")
  local root, marker = dir .. "/pkg", dir .. "/released"
  package(root, marker)
  local record = root .. "/.prova/var/running/held.json"

  local r = shell.run({ prova.bin, "start", "held" }, { cwd = root, merge_stderr = true, timeout = "120s" })
  t:expect(r.code, r.stdout):equals(0)
  local held = json.decode(fs.read(record))
  local pid = tostring(held.pid)
  t:defer(function()
    -- Only the pid this proof started, and only while it is still a prova (rule 16).
    local alive = shell.run({ "ps", "-p", pid, "-o", "comm=" }, { merge_stderr = true })
    if alive.code == 0 and alive.stdout:find("prova", 1, true) then
      shell.run({ "kill", pid }, { merge_stderr = true })
    end
  end)

  -- Another holder's claim, as a start after this record was lost would write it: pid 1 is never ours.
  held.pid = 1
  fs.write(record, json.encode(held))

  t:expect(wait_until(function() return shell.run({ "ps", "-p", pid }, { merge_stderr = true }).code ~= 0 end, 30),
    "the holder left once its record named another"):is_true()
  t:expect(fs.read(root .. "/.prova/var/running/held.log"), "the log says why, and that it tore nothing down")
    :contains("released: its run record now names pid 1; left to it, not torn down")
  t:expect(fs.exists(marker), "no teardown ran: the resources are the other holder's"):is_false()
  t:expect(json.decode(fs.read(record)).pid, "the other holder's record stays"):equals(1)
end)
