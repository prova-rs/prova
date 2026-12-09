--- A `timeout` or `idle_timeout` on a flow or group bounds every test and step under it that declares
--- none of its own. Both are advertised on `prova.UnitOpts`, and were enforced only per test and per
--- step: on a container they were dropped, which reads as configured (an adopter's ~30 s kind start-up
--- had to become its own test just to carry a bound). The nearest declaration wins.

local function run_one(ctx, body)
  local proj = ctx:tempdir() .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/b_test.lua", body)
  return shell.run(prova.bin, { cwd = proj, merge_stderr = true, timeout = "60s" })
end

-- A body that works for a second without asserting: alive, but silent.
local SLOW = 'shell.run({ "sleep", "1" }); t:expect(1):equals(1)'

prova.test("a flow's idle_timeout bounds each of its steps", function(t)
  local r = run_one(t, [[
prova.flow("bring-up", { idle_timeout = "300ms" }, function(flow)
  flow:step("the cluster starts", function(t) ]] .. SLOW .. [[ end)
end)
]])
  t:expect(r.code, "the step ran past its flow's bound"):equals(1)
  t:expect(r.stdout):contains("no progress for 300ms")
end)

prova.test("a group's timeout bounds each test in it", function(t)
  local r = run_one(t, [[
prova.group("slow ones", { timeout = "300ms" }, function(g)
  g:test("takes a second", function(t) ]] .. SLOW .. [[ end)
end)
]])
  t:expect(r.code, "the test ran past its group's bound"):equals(1)
  t:expect(r.stdout):contains("300ms")
end)

prova.test("a step's own bound overrides its flow's", function(t)
  local r = run_one(t, [[
prova.flow("bring-up", { idle_timeout = "300ms" }, function(flow)
  flow:step("the cluster starts", { idle_timeout = "5s" }, function(t) ]] .. SLOW .. [[ end)
end)
]])
  t:expect(r.code, "the step's own, longer bound held\n" .. r.stdout):equals(0)
end)
