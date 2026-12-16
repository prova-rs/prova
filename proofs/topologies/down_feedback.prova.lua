--- `prova down` says what the holder's teardown says
--- (docs/design/agent-ergonomics.md#down-shows-what-teardown-says).
---
--- The holder writes its teardown into `<var>/running/<name>.log`, as it wrote its bring-up. `start`
--- relays the bring-up; these pin that `down` relays the teardown, names the log, and calls a
--- teardown clean only when it was.
---
--- Resourceless by construction: the teardown's pause is a `shell.run` that sleeps, past the 400ms
--- activity threshold, and its failure is a deferred `error`.

local PORT = "19996"

--- A package with one registered topology whose teardown runs `teardown` (Lua).
local function package(root, teardown)
  fs.mkdir(root .. "/proofs")
  fs.mkdir(root .. "/plugins")
  fs.write(root .. "/proofs/a_test.lua",
    'prova.test("the suite runs", function(t) t:expect(1):equals(1) end)\n')
  fs.write(root .. "/plugins/kitchen.lua", [[
local M = {}
function M.stack(ctx)
  ctx:defer(function() ]] .. teardown .. [[ end)
  return { svc = { url = "http://127.0.0.1:]] .. PORT .. [[" } }
end
return M
]])
  fs.write(root .. "/prova.toml", [[
[run]
proofs = ["proofs"]

[dependencies]
kitchen = "plugins/kitchen.lua"

[topologies]
stack = { package = "kitchen", factory = "stack" }
]])
end

local function start(t, root)
  local r = shell.run({ prova.bin, "start", "stack" }, { cwd = root, merge_stderr = true, timeout = "180s" })
  t:expect(r.code, r.stdout):equals(0)
end

prova.test("`prova down` names the log and relays the teardown while it runs", {
  covers = "docs/design/agent-ergonomics.md#down-shows-what-teardown-says",
  proves = "`down` used to print one line, wait in silence while the holder narrated its teardown into a log nobody was reading, and print `torn down` — so a slow or warning teardown was invisible at the terminal that asked for it",
}, function(t)
  local root = t:tempdir("relay") .. "/pkg"
  package(root, 'shell.run("sleep 1") print("RELEASED-STACK")')
  start(t, root)

  local down = shell.run({ prova.bin, "down", "stack" }, { cwd = root, timeout = "120s" })
  t:expect(down.code, down.stderr):equals(0)
  t:expect(down.stderr, "the log is named"):contains("following")
  t:expect(down.stderr, "…by its path"):contains("stack.log")
  t:expect(down.stderr, "the teardown's narrated command arrives"):contains("sleep 1")
  t:expect(down.stderr, "…with the line that resolves it"):contains("done in")
  t:expect(down.stderr, "…and what the teardown itself printed"):contains("RELEASED-STACK")
  t:expect(down.stdout, "a clean teardown is reported clean"):contains("torn down stack.")
end)

prova.test("a teardown that fails is said, and `prova down` exits non-zero", {
  covers = "docs/design/agent-ergonomics.md#down-shows-what-teardown-says",
  proves = "the holder used to print `torn down.` and exit 0 after a failed teardown, and `down` echoed that all-clear — resources possibly still running, reported as released",
}, function(t)
  local root = t:tempdir("fail") .. "/pkg"
  package(root, 'error("TEARDOWN-BROKE")')
  start(t, root)

  local down = shell.run({ prova.bin, "down", "stack" }, { cwd = root, timeout = "120s" })
  t:expect(down.code, "a failed teardown is not a success"):never():equals(0)
  t:expect(down.stderr, "the holder's error is relayed"):contains("TEARDOWN-BROKE")
  t:expect(down.stderr, "down says the teardown was not clean"):contains("did not tear down cleanly")
  t:expect(down.stdout, "no false all-clear"):never():contains("torn down")
  local ps = shell.run({ prova.bin, "ps" }, { cwd = root, timeout = "30s" })
  t:expect(ps.stdout, "the holder exited and its record is gone"):contains("no topologies running")
end)
