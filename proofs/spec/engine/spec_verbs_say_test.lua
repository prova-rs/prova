--- The spec verbs say what they mean: a package with no spec source owes no claim, an id no claim
--- carries is said as such, and backfill's help is its own.

local function package(t, manifest)
  local proj = t:tempdir("pkg") .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n' .. (manifest or ""))
  fs.write(proj .. "/proofs/a_test.lua", 'prova.test("a", {}, function(t) t:expect(1):equals(1) end)\n')
  return proj
end

local function verb(proj, argv)
  local cmd = { prova.bin }
  for _, a in ipairs(argv) do cmd[#cmd + 1] = a end
  return shell.run(cmd, { cwd = proj, merge_stderr = true })
end

prova.test("backfill with no spec source owes nothing, as attest says there", {
  proves = "absent by default: a package that declares no [specs] is never told every proof is unbacked",
}, function(t)
  local r = verb(package(t), { "specs", "backfill" })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("no spec source declared here")
  t:expect(r.stdout):never():contains("UNBACKED")
end)

prova.test("backfill with a spec source still lists an unbacked proof", {
  proves = "the no-source answer is only for a package with no source",
}, function(t)
  local proj = package(t, '\n[[specs.source]]\ntype = "directory"\npath = "docs"\n')
  fs.mkdir(proj .. "/docs")
  local r = verb(proj, { "specs", "backfill" })
  t:expect(r.code):equals(1)
  t:expect(r.stdout):contains("UNBACKED  a")
end)

prova.test("specs backfill --help is backfill's own", {
  proves = "a verb's help says that verb, never the global usage",
}, function(t)
  local r = verb(package(t), { "specs", "backfill", "--help" })
  t:expect(r.code):equals(0)
  t:expect(r.stdout):contains("usage: prova specs backfill")
  t:expect(r.stdout):never():contains("run the given files/dirs")
end)

prova.test("attest on an id no claim carries says so, not that no proof covers it", {
  proves = "an unknown id is a different mistake from an unbound claim, and is said as one",
}, function(t)
  local proj = package(t, '\n[[specs.source]]\ntype = "directory"\npath = "docs"\n')
  fs.mkdir(proj .. "/docs")
  fs.write(proj .. "/docs/a.md", "# A\n\n<!-- claim: one -->\nOne.\n")
  local r = verb(proj, { "attest", "nope" })
  t:expect(r.code):equals(1)
  t:expect(r.stdout):contains("no claim has the id `nope`")
  t:expect(r.stdout):never():contains("no proof declares")
end)
