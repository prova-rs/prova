--- A fixture is built once however many ask at once (docs/design/lifecycle.md#a-fixture-is-built-once-however-many-ask).
--- Rows run side by side under --jobs, and a factory that awaits (a shell.run, an http wait) is a window in which a
--- second row asks for the same fixture. The second asker waits for the first build and takes its value or its error;
--- it never starts a build of its own.

local scaffold = require("scaffold")
local DOC = "docs/design/lifecycle.md#a-fixture-is-built-once-however-many-ask"

-- A factory that counts its builds in a file and takes a second over it, so every row asks while it runs.
local COUNTED = [[
local builds = os.getenv("BUILDS")
local function counted(ctx)
  local n = fs.exists(builds) and tonumber(fs.read(builds)) or 0
  fs.write(builds, tostring(n + 1))
  shell.run({ "sleep", "1" })
  return { token = tostring(n + 1) }
end
]]

local function run(t, proj, extra)
  local builds = proj .. "/builds.txt"
  local argv = { prova.bin, "--jobs", "6" }
  for _, a in ipairs(extra or {}) do argv[#argv + 1] = a end
  local r = shell.run(argv, { cwd = proj, merge_stderr = true, env = { BUILDS = builds }, timeout = "60s" })
  return r, fs.exists(builds) and fs.read(builds) or "0"
end

prova.test("rows that ask for a file's fixture at once share its one build", {
  covers = DOC,
  proves = "three rows under --jobs 6 asked for one Scope.File fixture while its factory awaited, and it was built three times (S, 12-24): every scope promise in learn fixtures was false the moment rows ran side by side",
}, function(t)
  local proj = scaffold.package(t, { name = "file", proofs = { ["once_test.lua"] = COUNTED .. [[
local shared = prova.fixture("shared", Scope.File, counted)
for i = 1, 4 do
  prova.test("row " .. i, function(t)
    t:expect(t:use(shared).token):equals("1")
  end)
end
]] } })
  local r, builds = run(t, proj)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("4 passed")
  t:expect(builds, "the factory ran once"):equals("1")
end)

prova.test("files of one suite that ask for its fixture at once share its one build", {
  covers = DOC,
  proves = "a Suite fixture is resolved through the same seam as a File one, so its readers in two files ask in the same window",
}, function(t)
  local proj = scaffold.package(t, { name = "suite" })
  fs.mkdir(proj .. "/proofs/both")
  fs.write(proj .. "/proofs/both/suite.lua", COUNTED .. [[
shared = prova.fixture("shared", Scope.Suite, counted)
]])
  for _, f in ipairs({ "a", "b" }) do
    fs.write(proj .. "/proofs/both/" .. f .. "_test.lua", [[
for i = 1, 2 do
  prova.test("]] .. f .. [[ row " .. i, function(t)
    t:expect(t:use(shared).token):equals("1")
  end)
end
]])
  end
  local r, builds = run(t, proj)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("4 passed")
  t:expect(builds, "the factory ran once for the suite"):equals("1")
end)

prova.test("rows that ask at once for a fixture that fails share its one error", {
  covers = DOC,
  proves = "a waiter takes the build's outcome whatever it is: a failure built once and replayed, as fixture-failure-memoization already holds for rows that ask one after another",
}, function(t)
  local proj = scaffold.package(t, { name = "fails", proofs = { ["fails_test.lua"] = COUNTED .. [[
local broken = prova.fixture("broken", Scope.File, function(ctx)
  counted(ctx)
  error("the conduct timed out")
end)
for i = 1, 3 do
  prova.test("reader " .. i, function(t) t:use(broken) end)
end
]] } })
  local r, builds = run(t, proj)
  t:expect(r.code, r.stdout):never():equals(0)
  t:expect(r.stdout):contains("3 failed")
  t:expect(builds, "the failing factory ran once"):equals("1")
  t:expect(r.stdout, "the waiters say the one recorded error"):contains("the conduct timed out")
end)

prova.test("a build whose row is stopped leaves its waiters to build it themselves, never stranded", {
  covers = DOC,
  proves = "the row that started a build can be stopped by its own timeout mid-factory; a waiter left on that build would wait forever, so the build's end, however it ends, wakes them",
}, function(t)
  local proj = scaffold.package(t, { name = "stopped", proofs = { ["stopped_test.lua"] = COUNTED .. [[
local shared = prova.fixture("shared", Scope.File, counted)
prova.test("the impatient row", { timeout = "300ms" }, function(t) t:use(shared) end)
for i = 1, 2 do
  prova.test("patient row " .. i, function(t)
    t:expect(t:use(shared).token):matches("^[12]$")
  end)
end
]] } })
  local r, builds = run(t, proj)
  t:expect(r.stdout, "the patient rows were not stranded"):contains("2 passed")
  t:expect(r.stdout):contains("1 failed")
  t:expect(builds, "the stopped build and at most the one that replaced it, never one per row"):matches("^[12]$")
end)
