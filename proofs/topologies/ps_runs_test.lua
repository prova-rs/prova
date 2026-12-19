--- `prova ps` shows what an in-flight run has up (docs/design/topologies.md#ps-shows-a-runs-topologies):
--- a run's own topology, beside the held ones, read-only, and what a killed run left, once.
---
--- The inner run holds a resourceless Suite-scoped topology until the proof writes a release file,
--- so the proof can look at it from outside while it is up.

local scratch = prova.fixture("ps-runs-scratch", Scope.File, function(ctx)
  local nth = 0
  return function()
    nth = nth + 1
    return ctx:tempdir(tostring(nth))
  end
end)

local function run(dir, args, env)
  return shell.run(prova.bin .. " " .. args, { cwd = dir, env = env or {}, merge_stderr = true })
end

--- A package whose one proof holds the `node` topology, of `scope` (Suite by default), until `release` exists.
local function holding(root, scope)
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/hold_test.lua", "local node = prova.topology(\"node\", Scope." .. (scope or "Suite") .. [[, function(ctx)
  return { instance_id = "i-0abc123", token = os.getenv("DEMO_API_TOKEN") }
end)
prova.test("holds the node until released", function(t)
  t:use(node)
  local release = os.getenv("PROVA_PROOF_RELEASE")
  prova.retry(function() return fs.exists(release) end, { timeout = "60s" })
end)
]])
end

--- Start the inner run and wait until `ps` shows its topology.
local function start_run(t, root, release, token)
  local proc = shell.spawn({ prova.bin }, {
    cwd = root,
    env = { PROVA_PROOF_RELEASE = release, DEMO_API_TOKEN = token },
  })
  t:defer(function() proc:stop() end)
  local ps = prova.retry(function()
    local r = run(root, "ps")
    if r.stdout:find("[run]", 1, true) then return r end
  end, { timeout = "60s", message = "ps never showed the run's topology" })
  return proc, ps
end

prova.test("ps shows a run's topology while the run has it up, and nothing once the run ends",
  { covers = "docs/design/topologies.md#ps-shows-a-runs-topologies" }, function(t)
  local root = t:use(scratch)()
  holding(root)
  local release = root .. "/release"
  local token = "s3cr3t-run-proof-" .. string.rep("v", 40)
  local proc, ps = start_run(t, root, release, token)

  t:expect(ps.stdout, "the topology, its kind, its pid and its run"):matches("node  %[run%]  pid %d+  up %d+s  run run%-")
  t:expect(ps.stdout, "its value said"):contains("    instance_id = i-0abc123")
  t:expect(ps.stdout, "the run's secret masked in any shell"):never():contains(token)
  t:expect(ps.stdout, "the field still said"):contains("    token = [redacted:")

  local listed = json.decode(run(root, "ps --json").stdout)
  local row = listed[1]
  t:expect(#listed, "one row"):equals(1)
  t:expect(row.kind):equals("run")
  t:expect(row.name):equals("node")
  t:expect(row.status):equals("running")
  t:expect(row.run_id, "the run named"):matches("^run%-")
  t:expect(row.value.instance_id):equals("i-0abc123")

  local records = fs.glob(root .. "/.prova/var/running/runs", "*.json")
  t:expect(#records, "the run keeps one record"):equals(1)
  t:expect(fs.read(records[1]), "the raw value is not kept"):never():contains(token)

  run(root, "down node")
  t:expect(proc:running(), "down leaves a run's topology to its run"):equals(true)

  fs.write(release, "go")
  t:expect(proc:wait(), "the run passes"):equals(0)
  local after = run(root, "ps").stdout
  t:expect(after, "nothing up once the run ends"):contains("no topologies running")
  t:expect(after, "a finished run's kept record is not read as one in flight"):never():contains("[unreadable]")
  t:expect(#fs.glob(root .. "/.prova/var/running/runs", "*.json"), "its record removed"):equals(0)
end)

prova.test("a killed run's topology is shown stale once, then its record is gone",
  { covers = "docs/design/topologies.md#ps-shows-a-runs-topologies" }, function(t)
  local root = t:use(scratch)()
  holding(root)
  local proc = start_run(t, root, root .. "/never", "s3cr3t-killed-run")
  proc:stop()

  local stale = run(root, "ps")
  t:expect(stale.stdout, "said stale, with what it had up"):matches("node  %[stale run%]  pid %d+")
  t:expect(stale.stdout):contains("its run is gone: what it had up may still be running")
  t:expect(stale.stdout):contains("    instance_id = i-0abc123")
  t:expect(run(root, "ps").stdout, "said once"):contains("no topologies running")
end)

prova.test("a run's topology stays in ps until its teardown has finished",
  { covers = "docs/design/topologies.md#ps-shows-a-runs-topologies" }, function(t)
  local root = t:use(scratch)()
  holding(root)
  fs.write(root .. "/proofs/hold_test.lua", [[
local node = prova.topology("node", Scope.Suite, function(ctx)
  ctx:defer(function()
    fs.write(os.getenv("PROVA_PROOF_TEARING"), "1")
    prova.retry(function() return fs.exists(os.getenv("PROVA_PROOF_TORN")) end, { timeout = "60s" })
  end)
  return { instance_id = "i-0abc123" }
end)
prova.test("uses the node", function(t) t:use(node) end)
]])
  local tearing, torn = root .. "/tearing", root .. "/torn"
  local proc = shell.spawn({ prova.bin }, { cwd = root, env = { PROVA_PROOF_TEARING = tearing, PROVA_PROOF_TORN = torn } })
  t:defer(function() proc:stop() end)
  prova.retry(function() return fs.exists(tearing) end, { timeout = "60s", message = "the teardown never started" })

  t:expect(run(root, "ps").stdout, "still up while it tears down"):matches("node  %[run%]  pid %d+")
  fs.write(torn, "1")
  t:expect(proc:wait(), "the run passes"):equals(0)
  t:expect(run(root, "ps").stdout, "gone once torn down"):contains("no topologies running")
end)

prova.test("ps shows a run-scoped topology too, up until the run ends",
  { covers = "docs/design/topologies.md#ps-shows-a-runs-topologies" }, function(t)
  local root = t:use(scratch)()
  holding(root, "Run")
  local release = root .. "/release"
  local proc, ps = start_run(t, root, release, "s3cr3t-run-scoped")
  t:expect(ps.stdout, "the run-wide instance said"):matches("node  %[run%]  pid %d+  up %d+s  run run%-")
  t:expect(ps.stdout):contains("    instance_id = i-0abc123")
  fs.write(release, "go")
  t:expect(proc:wait(), "the run passes"):equals(0)
  t:expect(run(root, "ps").stdout, "nothing up once the run ends"):contains("no topologies running")
end)
