--- One registered topology built on another (docs/design/topologies.md#composed-topology): the outer
--- factory calls the inner package's factory with its own `ctx`, so the inner comes up first, goes down
--- last (ctx teardown is LIFO), and its endpoints are part of the outer's value. The same composite is a
--- test's fixture and what `prova start` holds, and both see the inner endpoint answer.

--- A package with two registered topologies: `host` (the inner) and `node` (built on `host`). Each
--- serves a real HTTP mock and logs its lifecycle to `log`.
local function composed(root)
  local log = root .. "/lifecycle.log"
  fs.mkdir(root .. "/proofs")
  fs.mkdir(root .. "/plugins")
  fs.write(root .. "/plugins/base.lua", [[
local M = {}
local function say(path, line) shell.run({ "sh", "-c", 'echo "$1" >> "$2"', "say", line, path }) end
M.say = say
function M.host(ctx, opts)
  local m = http.mock(ctx)
  m:on{ method = "GET", path = "/who" }:reply{ status = 200, body = "host" }
  say(opts.log, "host up")
  ctx:defer(function() say(opts.log, "host down") end)
  return { url = m.url }
end
return M
]])
  fs.write(root .. "/plugins/node.lua", [[
local base = require("base")
local M = {}
function M.node(ctx, opts)
  local host = base.host(ctx, opts)          -- the inner topology, on this ctx: up first, down last
  local m = http.mock(ctx)
  m:on{ method = "GET", path = "/host" }:reply{ status = 200, body = host.url }
  base.say(opts.log, "node up")
  ctx:defer(function() base.say(opts.log, "node down") end)
  return { host = host, node = { url = m.url } }
end
return M
]])
  fs.write(root .. "/proofs/composite_test.lua", [[
local node = prova.topology("node", function(ctx) return require("node").node(ctx, { log = ]] .. string.format("%q", log) .. [[ }) end)
prova.test("the inner endpoint answers, and the outer knows it", function(t)
  local env = t:use(node)
  t:expect(http.get(env.host.url .. "/who").body):equals("host")
  t:expect(http.get(env.node.url .. "/host").body):equals(env.host.url)
end)
]])
  fs.write(root .. "/prova.toml", table.concat({
    '[run]', 'proofs = ["proofs"]', '',
    '[dependencies]', 'base = "plugins/base.lua"', 'node = "plugins/node.lua"', '',
    '[topologies]',
    string.format('host = { package = "base", factory = "host", options = { log = %q } }', log),
    string.format('node = { package = "node", factory = "node", options = { log = %q } }', log),
  }, "\n") .. "\n")
  return log
end

local function lines(path)
  local out = {}
  for line in fs.read(path):gmatch("[^\n]+") do
    out[#out + 1] = line
  end
  return out
end

local function verb(root, ...)
  return shell.run({ prova.bin, ... }, { cwd = root, env = { PROVA_VAR_DIR = "" }, merge_stderr = true, timeout = "60s" })
end

prova.test("a composed topology held by start: the inner up first and down last, its endpoint reachable", {
  covers = "docs/design/topologies.md#composed-topology",
}, function(t)
  local root = t:tempdir("composed") .. "/pkg"
  local log = composed(root)
  local started = verb(root, "start", "node")
  t:defer(function() verb(root, "down", "node") end)
  t:expect(started.code, started.stdout):equals(0)

  local value = json.decode(fs.read(root .. "/.prova/var/running/node.json")).value
  t:expect(http.get(value.host.url .. "/who").body, "the inner endpoint, from the held record"):equals("host")
  t:expect(http.get(value.node.url .. "/host").body, "the outer was handed the inner's endpoint"):equals(value.host.url)

  local ps = verb(root, "ps")
  t:expect(ps.stdout, "ps shows the inner's endpoint"):contains(value.host.url)
  t:expect(ps.stdout, "and the outer's"):contains(value.node.url)

  local down = verb(root, "down", "node")
  t:expect(down.code, down.stdout):equals(0)
  t:expect(lines(log)):equals({ "host up", "node up", "node down", "host down" })
end)

prova.test("the same composite is a test's fixture, torn down in the same order", {
  covers = "docs/design/topologies.md#composed-topology",
}, function(t)
  local root = t:tempdir("fixture") .. "/pkg"
  local log = composed(root)
  local r = verb(root)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("1 passed, 0 failed")
  t:expect(lines(log)):equals({ "host up", "node up", "node down", "host down" })
end)

prova.test("`prova up` holds the composite attached; Ctrl-C takes the inner down last", {
  requires = { "unix" },
  covers = "docs/design/topologies.md#composed-topology",
}, function(t)
  local root = t:tempdir("up") .. "/pkg"
  local log = composed(root)
  local proc = shell.spawn({ prova.bin, "up", "node" }, { cwd = root, env = { PROVA_VAR_DIR = "" } })
  t:defer(function() verb(root, "down", "node") end)
  local record = root .. "/.prova/var/running/node.json"
  local ready = prova.retry(function()
    local v = fs.exists(record) and json.decode(fs.read(record))
    assert(v and v.value and v.value.host, "not ready")
    return v.value
  end, { timeout = "30s", interval = "100ms" })
  t:expect(http.get(ready.host.url .. "/who").body, "the inner endpoint, while up holds it"):equals("host")
  shell.run("kill -INT " .. proc.pid)
  proc:wait()
  t:expect(lines(log)):equals({ "host up", "node up", "node down", "host down" })
end)

prova.test("learn topologies teaches the shape", { covers = "docs/design/topologies.md#composed-topology" }, function(t)
  local r = shell.run({ prova.bin, "learn", "topologies" }, { merge_stderr = true, timeout = "30s" })
  t:expect(r.stdout):contains("## One topology on another")
  t:expect(r.stdout, "the inner factory, on the outer's ctx"):contains('require("ec2").host(ctx, opts)')
  t:expect(r.stdout, "and the order that follows"):contains("so the inner goes down last")
  t:expect(r.stdout, "a held environment's trade"):contains("A held environment accumulates state")
  t:expect(r.stdout, "the runner's side of the vantage"):contains("probe it yourself")
end)
