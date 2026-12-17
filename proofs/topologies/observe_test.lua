--- Proofs from what a live system shows (docs/design/topologies.md#observe-then-prove): hold a topology,
--- probe it with `prova eval --topology`, record each observation with the command that showed it as a
--- backlog item, promote the contract to a claim, and prove it, first against the held instance and
--- then fresh. `learn observe` walks the same loop.

--- A package whose `node` topology writes a config the repository never states: it reads the node's
--- address from `iface` and writes it to `config.json`, as an agent on a machine would.
local function package(root)
  fs.mkdir(root .. "/proofs")
  fs.mkdir(root .. "/plugins")
  fs.mkdir(root .. "/docs/design")
  fs.write(root .. "/docs/design/node.md", "# Node\n\nWhat a running node does.\n")
  fs.write(root .. "/plugins/svc.lua", [[
local M = {}
function M.node(ctx, opts)
  local dir = opts.dir
  fs.mkdir(dir)
  fs.write(dir .. "/iface", "10.0.0.4")
  fs.write(dir .. "/config.json", json.encode({ node = { ip = fs.read(dir .. "/iface") } }))
  ctx:defer(function() fs.remove_all(dir) end)
  return { dir = dir }
end
function M.slow(ctx)
  shell.run("sleep 15")
  return { ok = true }
end
return M
]])
  fs.write(root .. "/prova.toml", table.concat({
    '[run]', 'proofs = ["proofs"]', '',
    '[dependencies]', 'svc = "plugins/svc.lua"', '',
    '[topologies]', string.format('node = { package = "svc", factory = "node", options = { dir = %q } }', root .. "/machine"),
    'slow = { package = "svc", factory = "slow" }',
    string.format('orders-db = { package = "svc", factory = "node", options = { dir = %q } }', root .. "/orders"), '',
    '[[specs.source]]', 'type = "directory"', 'path = "docs/design"',
  }, "\n") .. "\n")
end

local function verb(root, args)
  local cmd = { prova.bin }
  for _, a in ipairs(args) do
    cmd[#cmd + 1] = a
  end
  return shell.run(cmd, { cwd = root, env = { PROVA_VAR_DIR = "" }, merge_stderr = true, timeout = "60s" })
end

local PROBE = 'return json.decode(fs.read(node.dir .. "/config.json")).node.ip'

prova.test("hold, probe, record with the command, promote, prove live then fresh", {
  covers = "docs/design/topologies.md#observe-then-prove",
}, function(t)
  local root = t:tempdir("observe") .. "/pkg"
  package(root)
  local started = verb(root, { "start", "node" })
  t:defer(function() verb(root, { "down", "node" }) end)
  t:expect(started.code, started.stdout):equals(0)

  -- Probe: the held value is the global `node`; the eval says it reads live state.
  local seen = verb(root, { "eval", "--topology", "node", PROBE })
  t:expect(seen.code, seen.stdout):equals(0)
  t:expect(seen.stdout):contains("probing held topology \"node\"")
  t:expect(seen.stdout):contains("10.0.0.4")

  -- Record, with the command: captured, not yet owed.
  local cmd = "prova eval --topology node '" .. PROBE .. "'"
  local captured = verb(root, { "specs", "capture", "writes-node-ip",
    "The node writes its address to config.json's node.ip. Observed: " .. cmd .. " gave 10.0.0.4.",
    "--file", "docs/design/node.md" })
  t:expect(captured.code, captured.stdout):equals(0)
  t:expect(fs.read(root .. "/docs/design/node.md"), "the command is in the record"):contains(cmd)
  t:expect(verb(root, { "owed" }).stdout, "an observation is not owed"):never():contains("writes-node-ip")

  -- The contract: promoted, owed.
  t:expect(verb(root, { "specs", "promote", "writes-node-ip" }).code):equals(0)
  local owed = verb(root, { "owed" }).stdout
  t:expect(owed):contains("UNPROVEN")
  t:expect(owed):contains("writes-node-ip")

  -- Prove it: the value against its source, live and then fresh.
  fs.write(root .. "/proofs/node_test.lua", string.format([[
local node = prova.topology("node", function(ctx) return require("svc").node(ctx, { dir = %q }) end)
prova.test("the node writes its address to config.json", { covers = "docs/design/node.md#writes-node-ip" }, function(t)
  local n = t:use(node)
  t:expect(json.decode(fs.read(n.dir .. "/config.json")).node.ip):equals(fs.read(n.dir .. "/iface"))
end)
]], root .. "/fresh-machine"))
  local live = verb(root, { "--topology", "node" })
  t:expect(live.code, live.stdout):equals(0)
  t:expect(live.stdout, "the run says it judged live state"):contains("LIVE state")
  local fresh = verb(root, { "--fresh" })
  t:expect(fresh.code, fresh.stdout):equals(0)
  local attest = verb(root, { "attest" })
  t:expect(attest.code, attest.stdout):equals(0)
  t:expect(verb(root, { "owed" }).stdout):never():contains("UNPROVEN")
end)

prova.test("eval --topology with nothing held is refused, naming how to hold it", {
  covers = "docs/design/topologies.md#observe-then-prove",
}, function(t)
  local root = t:tempdir("none") .. "/pkg"
  package(root)
  local r = verb(root, { "eval", "--topology", "node", "return node" })
  t:expect(r.code, "refused, not evaluated against nothing"):never():equals(0)
  t:expect(r.stdout):contains("no held topology by that name is running")
  t:expect(r.stdout, "and how to hold one"):contains("prova start node")
end)

prova.test("a held name Lua can't spell is reached as _G[name], as eval's help says", {
  requires = { "unix" },
  covers = "docs/design/topologies.md#observe-then-prove",
}, function(t)
  local root = t:tempdir("hyphen") .. "/pkg"
  package(root)
  local started = verb(root, { "start", "orders-db" })
  t:defer(function() verb(root, { "down", "orders-db" }) end)
  t:expect(started.code, started.stdout):equals(0)
  local r = verb(root, { "eval", "--topology", "orders-db", 'return _G["orders-db"].dir' })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains(root .. "/orders")
  t:expect(verb(root, { "eval", "--help" }).stdout, "the help teaches the form"):contains('_G["orders-db"]')
end)

prova.test("eval --topology on a holder still starting is refused, never bound to its empty value", {
  requires = { "unix" },
  covers = "docs/design/topologies.md#observe-then-prove",
}, function(t)
  local root = t:tempdir("starting") .. "/pkg"
  package(root)
  local proc = shell.spawn({ prova.bin, "start", "slow" }, { cwd = root, env = { PROVA_VAR_DIR = "" } })
  t:defer(function()
    verb(root, { "down", "slow" })
    proc:stop()
  end)
  prova.retry(function()
    return fs.exists(root .. "/.prova/var/running/slow.json")
  end, { timeout = "30s", every = "100ms" })
  local r = verb(root, { "eval", "--topology", "slow", "return slow" })
  t:expect(r.code):never():equals(0)
  t:expect(r.stdout):contains("still starting")
end)

prova.test("MCP eval { topology } binds a topology `prova start` holds, by the same name", {
  covers = "docs/design/topologies.md#observe-then-prove",
}, function(t)
  local root = t:tempdir("mcp") .. "/pkg"
  package(root)
  t:expect(verb(root, { "start", "node" }).code):equals(0)
  t:defer(function() verb(root, { "down", "node" }) end)
  local sess = stdio.spawn(t, { cmd = { prova.bin, "mcp" }, cwd = root, env = { PROVA_VAR_DIR = "" }, framing = "line", codec = "json" })
  sess:send({ jsonrpc = "2.0", id = 1, method = "initialize",
    params = { protocolVersion = "2024-11-05", capabilities = {}, clientInfo = { name = "proof", version = "0" } } })
  sess:recv({ where = { id = 1 }, timeout = "60s" })
  sess:send({ jsonrpc = "2.0", method = "notifications/initialized" })
  sess:send({ jsonrpc = "2.0", id = 2, method = "tools/call",
    params = { name = "eval", arguments = { topology = "node", code = PROBE } } })
  local resp = sess:recv({ where = { id = 2 }, timeout = "60s" })
  sess:eof()
  sess:wait({ timeout = "60s" })
  t:expect(resp.result.isError, resp.result.content[1].text):never():is_truthy()
  t:expect(json.decode(resp.result.content[1].text)):equals("10.0.0.4")
end)

prova.test("learn observe walks the loop, each step by its command", {
  covers = "docs/design/topologies.md#observe-then-prove",
}, function(t)
  local s = verb(".", { "learn", "observe" }).stdout
  t:expect(s):contains("# observe — proofs from what a live system shows")
  for _, step in ipairs({ "prova start node", "prova eval --topology node", "prova specs capture",
    "prova specs\npromote <id>", "prova --topology node", "prova --fresh", "prova attest" }) do
    t:expect(s, step):contains(step)
  end
  t:expect(verb(".", { "learn", "live-evidence" }).stdout, "an agent's word reaches it"):contains("# observe — ")
end)
