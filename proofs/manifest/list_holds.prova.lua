--- A listing says the capacity holds its selection asks, before anything runs
--- (docs/design/verifiers.md#a-listing-says-its-holds): a sweep that must ask a swarm-wide slot as
--- well as its machine's reads `holds` from `--list --format json`, never by running the suite.

local fs, json, shell = prova.fs, prova.json, prova.shell

--- A file whose top level configures the conduct's hold, as a repo's nextest leg does.
local HELD = [=[
local cargo = require("prova.cargo")
cargo.configure{ hold = { "anemnez-swarm-slot", "hold", "--" }, hold_groups = { "swarm" } }
prova.test("the unit-test account", { tags = { "ut" } }, function() end)
]=]

local PLAIN = [=[
prova.test("a plain row", { tags = { "plain" } }, function() end)
]=]

local function project(t, files, name)
  local dir = t:tempdir() .. "/" .. (name or "pkg")
  fs.write(dir .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[profiles.ut]\ndescription = "the unit tests"\nproofs = ["proofs"]\n')
  for name, body in pairs(files) do
    fs.write(dir .. "/proofs/" .. name, body)
  end
  return dir
end

--- `prova [run <profile>] --list --format json`, as a sweep reads it: `lead` is what comes before `--list`.
local function listing(t, dir, lead, ...)
  local argv = { prova.bin }
  for _, a in ipairs(lead) do argv[#argv + 1] = a end
  for _, a in ipairs({ "--list", "--format", "json" }) do argv[#argv + 1] = a end
  for _, a in ipairs({ ... }) do argv[#argv + 1] = a end
  local r = shell.run(argv, { cwd = dir, merge_stderr = false, timeout = "60s" })
  t:expect(r.code, "the listing answers:\n" .. r.stdout .. r.stderr):equals(0)
  return json.decode(r.stdout), r.stdout
end

prova.test("a listing says each selected file's capacity hold: its argv and groups", {
  covers = "docs/design/verifiers.md#a-listing-says-its-holds",
}, function(t)
  local dir = project(t, { ["ut/nextest.prova.lua"] = HELD, ["plain.prova.lua"] = PLAIN })
  local out, raw = listing(t, dir, { "run", "ut" })
  t:expect(type(out.holds), "a top-level holds:\n" .. raw):equals("table")
  t:expect(#out.holds, "one entry, the held file's:\n" .. raw):equals(1)
  local h = out.holds[1]
  t:expect(h.file, "the file, from the package root"):equals("proofs/ut/nextest.prova.lua")
  t:expect(table.concat(h.argv, " "), "the hold's argv"):equals("anemnez-swarm-slot hold --")
  t:expect(table.concat(h.groups, " "), "the groups it is for"):equals("swarm")
end)

prova.test("a listing whose selection asks no hold says holds: [], and a deselected file asks nothing", {
  covers = "docs/design/verifiers.md#a-listing-says-its-holds",
}, function(t)
  local dir = project(t, { ["ut/nextest.prova.lua"] = HELD, ["plain.prova.lua"] = PLAIN })
  local out, raw = listing(t, dir, {}, "--tags", "plain")
  t:expect(type(out.holds), "holds is said, never left out:\n" .. raw):equals("table")
  t:expect(#out.holds, "the held file isn't selected:\n" .. raw):equals(0)
  t:expect(raw, "said as an empty list"):contains('"holds":[]')
  local none = project(t, { ["plain.prova.lua"] = PLAIN }, "none")
  local _, bare = listing(t, none, {})
  t:expect(bare, "a suite with no hold at all"):contains('"holds":[]')
end)

prova.test("a hold taken back with hold = {} is asked by no file", {
  covers = "docs/design/verifiers.md#a-listing-says-its-holds",
}, function(t)
  local dir = project(t, {
    ["ut/nextest.prova.lua"] = HELD .. 'cargo.configure{ hold = {} }\n',
  })
  local _, raw = listing(t, dir, {})
  t:expect(raw, "the last configure is the suite's"):contains('"holds":[]')
end)
