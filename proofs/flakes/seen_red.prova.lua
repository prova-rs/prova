--- Never seen red (docs/design/agent-ergonomics.md#never-seen-red), black-box: a run names the tests it ran that have
--- never failed by their own assertion, in its output, in `last-run.json` (`never_seen_red`) and in the MCP run
--- answer. A note, never a verdict: the exit is the run's own. Only a leaf's own assertion counts as red: a runtime
--- error or a file that fails to load says nothing about what the test asserts. A fresh ledger (a new home, a CI
--- checkout) adopts what it finds and says how many, so a suite that predates the ledger is not reported whole.

local sandbox = prova.fixture("seen-red-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg = root .. "/pkg"
  fs.mkdir(pkg .. "/proofs")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/proofs/steady_test.lua", [[
prova.test("steady", function(t)
  t:expect(1 + 1):equals(2)
end)
]])
  return { root = root, pkg = pkg, mode = root .. "/mode" }
end)

--- A test whose body does what `mode` says: pass, fail its own assertion, or raise.
local function add_moody(sb)
  fs.write(sb.mode, "pass")
  fs.write(sb.pkg .. "/proofs/moody_test.lua", string.format([[
local mode = %q
prova.test("moody", function(t)
  local m = fs.read(mode)
  if m == "error" then
    error("boom: not an assertion")
  end
  t:expect(m):equals("pass")
end)
]], sb.mode))
end

local function prova_in(pkg, args)
  local cmd = { prova.bin }
  for _, a in ipairs(args or {}) do
    cmd[#cmd + 1] = a
  end
  return shell.run(cmd, { cwd = pkg, env = { PROVA_VAR_DIR = "" }, merge_stderr = true, timeout = "120s" })
end

local function record(pkg)
  return json.decode(fs.read(pkg .. "/.prova/var/last-run.json"))
end

--- The ledger's seen rows, as { test → greatest state } and in order.
local function seen(pkg)
  local path = pkg .. "/.prova/var/flakes.jsonl"
  local rows, by = {}, {}
  if fs.exists(path) then
    for line in fs.read(path):gmatch("[^\n]+") do
      local row = json.decode(line)
      if row.kind == "seen" then
        rows[#rows + 1] = row
        by[row.test] = row.state
      end
    end
  end
  return by, rows
end

local function state_of(pkg, name)
  for test, state in pairs((seen(pkg))) do
    if test:find(name, 1, true) then
      return state
    end
  end
  return nil
end

prova.test("a fresh ledger adopts what it finds, and says how many", function(t)
  local sb = t:use(sandbox)
  local r = prova_in(sb.pkg)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "the run says the ledger was fresh"):contains("seen-red: adopted 1 test on a fresh ledger")
  t:expect(r.stdout, "an adopted test is not reported"):never():contains("never seen red")
  t:expect(record(sb.pkg).seen_adopted):equals(1)
  t:expect(record(sb.pkg).never_seen_red, "nothing unproven"):equals(nil)
  t:expect(state_of(sb.pkg, "steady")):equals("adopted")

  local again = prova_in(sb.pkg)
  t:expect(again.stdout, "adoption is said once"):never():contains("adopted")
  local _, rows = seen(sb.pkg)
  t:expect(#rows, "a run that changes nothing appends nothing"):equals(1)
end)

prova.test("a test added later is named until its own assertion goes red; a runtime error does not count", function(t)
  local sb = t:use(sandbox)
  prova_in(sb.pkg)
  add_moody(sb)

  local new = prova_in(sb.pkg)
  t:expect(new.code, "a note, never a verdict: the run is green\n" .. new.stdout):equals(0)
  t:expect(new.stdout):contains("seen-red: 1 test never seen red")
  t:expect(new.stdout, "naming it"):contains("moody")
  t:expect(new.stdout, "not the adopted one"):never():contains("  proofs/steady")
  local never = record(sb.pkg).never_seen_red
  t:expect(#never):equals(1)
  t:expect(never[1]):contains("moody")
  t:expect(state_of(sb.pkg, "moody")):equals("new")

  fs.write(sb.mode, "error")
  local raised = prova_in(sb.pkg)
  t:expect(raised.code, raised.stdout):equals(1)
  t:expect(state_of(sb.pkg, "moody"), "a raise is not its assertion"):equals("new")
  fs.write(sb.mode, "pass")
  t:expect(prova_in(sb.pkg).stdout, "so it is still named"):contains("seen-red: 1 test never seen red")

  fs.write(sb.mode, "fail")
  local red = prova_in(sb.pkg)
  t:expect(red.code, red.stdout):equals(1)
  t:expect(state_of(sb.pkg, "moody"), "its own assertion failed"):equals("red")
  fs.write(sb.mode, "pass")
  local green = prova_in(sb.pkg)
  t:expect(green.code, green.stdout):equals(0)
  t:expect(green.stdout, "seen red once, never named again"):never():contains("never seen red")
  t:expect(record(sb.pkg).never_seen_red):equals(nil)
end)

prova.test("a file that fails to load writes no seen row; once it loads, its test is new, not red", function(t)
  local sb = t:use(sandbox)
  prova_in(sb.pkg)
  local broken = sb.pkg .. "/proofs/broken_test.lua"
  fs.write(broken, 'prova.test("broken", function(t)\n  t:expect(1):equals(\nend)\n')
  local _, before = seen(sb.pkg)
  local r = prova_in(sb.pkg)
  t:expect(r.code, r.stdout):equals(1)
  local _, after = seen(sb.pkg)
  t:expect(#after, "a load error is no leaf's assertion: no row for any node of it"):equals(#before)

  fs.write(broken, 'prova.test("broken", function(t)\n  t:expect(1):equals(1)\nend)\n')
  local fixed = prova_in(sb.pkg)
  t:expect(fixed.code, fixed.stdout):equals(0)
  t:expect(state_of(sb.pkg, "broken")):equals("new")
  t:expect(fixed.stdout):contains("seen-red: 1 test never seen red")
end)

prova.test("a falsify run that turns a test red counts it seen red", function(t)
  local sb = t:use(sandbox)
  prova_in(sb.pkg)
  fs.write(sb.pkg .. "/proofs/guarded_test.lua", [[
local state = { broken = false }
prova.test("guarded", { falsified_by = function(t) state.broken = true end }, function(t)
  t:expect(state.broken):equals(false)
end)
]])
  t:expect(prova_in(sb.pkg).stdout):contains("seen-red: 1 test never seen red")
  local f = prova_in(sb.pkg, { "tests", "falsify" })
  t:expect(f.code, "the falsifier turned it red, so falsify passes\n" .. f.stdout):equals(0)
  t:expect(state_of(sb.pkg, "guarded")):equals("red")
  t:expect(prova_in(sb.pkg).stdout):never():contains("never seen red")
end)

--- One MCP `run` call over stdio, answered by id: the decoded result and its error flag.
local function mcp_run(t, pkg)
  local sess = stdio.spawn(t, {
    cmd = { prova.bin, "mcp" },
    cwd = pkg,
    env = { PROVA_VAR_DIR = "" },
    framing = "line",
    codec = "json",
  })
  sess:send({
    jsonrpc = "2.0",
    id = 1,
    method = "initialize",
    params = { protocolVersion = "2024-11-05", capabilities = {}, clientInfo = { name = "proof", version = "0" } },
  })
  sess:recv({ where = { id = 1 }, timeout = "60s" })
  sess:send({ jsonrpc = "2.0", method = "notifications/initialized" })
  sess:send({ jsonrpc = "2.0", id = 2, method = "tools/call", params = { name = "run", arguments = {} } })
  local resp = sess:recv({ where = { id = 2 }, timeout = "120s" })
  sess:eof()
  sess:wait({ timeout = "60s" })
  return json.decode(resp.result.content[1].text), resp.result.isError
end

prova.test("the MCP run answer names them too, and is no error for it", function(t)
  local sb = t:use(sandbox)
  local first = mcp_run(t, sb.pkg)
  t:expect(first.seen_adopted, "a fresh ledger, over MCP as on the CLI"):equals(1)
  add_moody(sb)
  local answer, is_error = mcp_run(t, sb.pkg)
  t:expect(is_error, "a note, never a verdict"):equals(false)
  t:expect(#answer.never_seen_red):equals(1)
  t:expect(answer.never_seen_red[1]):contains("moody")
  t:expect(state_of(sb.pkg, "moody"), "kept in the same ledger the CLI keeps"):equals("new")
end)
