--- The spec-chain verbs answer --format json: owed, attest, specs backfill and tests each print one
--- JSON document a script can parse, in the shape the MCP tool of the same name returns, and keep
--- their exit. An unknown flag is refused by name, never swallowed.

local function package(t)
  local proj = t:tempdir("pkg") .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.mkdir(proj .. "/docs")
  fs.write(proj .. "/prova.toml",
    '[run]\nproofs = ["proofs"]\n\n[[specs.source]]\ntype = "directory"\npath = "docs"\n')
  fs.write(proj .. "/docs/a.md", "# A\n\n<!-- claim: one -->\nOne.\n\n<!-- claim: two -->\nTwo.\n")
  fs.write(proj .. "/proofs/a_test.lua", table.concat({
    'prova.test("covered", { covers = "docs/a.md#one" }, function(t) t:expect(1):equals(1) end)',
    'prova.test("bare", {}, function(t) t:expect(1):equals(1) end)',
  }, "\n") .. "\n")
  return proj
end

local function verb(proj, argv)
  local cmd = { prova.bin }
  for _, a in ipairs(argv) do cmd[#cmd + 1] = a end
  return shell.run(cmd, { cwd = proj, check = false })
end

local function by(rows, key, value)
  for _, r in ipairs(rows) do
    if r[key] == value then return r end
  end
end

prova.test("owed --format json lists each debt as a row", {
  proves = "owed's JSON carries the MCP owed rows: status, subject and detail",
}, function(t)
  local r = verb(package(t), { "owed", "--format", "json" })
  t:expect(r.code, r.stderr):equals(0)
  local doc = json.decode(r.stdout)
  local row = by(doc.owed, "status", "UNPROVEN")
  t:expect(row ~= nil, r.stdout):equals(true)
  t:expect(row.subject):contains("docs/a.md#two")
  t:expect(row.detail):contains("no proof covers it")
  t:expect(by(doc.owed, "subject", "docs/a.md#one"), "a covered claim is not owed"):equals(nil)
end)

prova.test("owed refuses a flag it does not know", {
  proves = "a flag owed does not read is refused by name, never silently ignored",
}, function(t)
  local r = verb(package(t), { "owed", "--formatt", "json" })
  t:expect(r.code):equals(78)
  t:expect(r.stderr):contains('unexpected argument "--formatt"')
end)

prova.test("attest --format json answers the MCP attest shape, with its exit", {
  proves = "attested and unbound verdicts come back as JSON, exit 0 and 1 as in the console",
}, function(t)
  local proj = package(t)
  t:expect(verb(proj, {}).code):equals(0)

  local yes = verb(proj, { "attest", "one", "--format", "json" })
  t:expect(yes.code, yes.stdout):equals(0)
  local doc = json.decode(yes.stdout)
  t:expect(doc.address):equals("docs/a.md#one")
  t:expect(doc.attested):equals(true)
  t:expect(doc.verdict):equals("attested")
  t:expect(doc.proof):contains("covered")

  local no = verb(proj, { "attest", "docs/a.md#two", "--format", "json" })
  t:expect(no.code):equals(1)
  local nd = json.decode(no.stdout)
  t:expect(nd.attested):equals(false)
  t:expect(nd.verdict):equals("unbound")

  local unknown = verb(proj, { "attest", "nope", "--format", "json" })
  t:expect(unknown.code):equals(1)
  t:expect(json.decode(unknown.stdout).reason):contains("no claim has the id `nope`")
end)

prova.test("attest --format json with no address points at evidence", {
  proves = "the whole-account gate is a console answer; its JSON lives in evidence, and the refusal says so",
}, function(t)
  local r = verb(package(t), { "attest", "--format", "json" })
  t:expect(r.code):equals(78)
  t:expect(r.stderr):contains("prova evidence --format json")
end)

prova.test("specs backfill --format json lists the unbacked proofs", {
  proves = "backfill's JSON names each unbacked proof and keeps its exit 1",
}, function(t)
  local r = verb(package(t), { "specs", "backfill", "--format", "json" })
  t:expect(r.code, r.stdout):equals(1)
  local doc = json.decode(r.stdout)
  t:expect(#doc.unbacked):equals(1)
  t:expect(doc.unbacked[1]):equals("bare")
end)

prova.test("tests --format json carries each leaf's state and covers", {
  proves = "tests' JSON shows what covers each leaf, which the console listing does not",
}, function(t)
  local r = verb(package(t), { "tests", "--format", "json" })
  t:expect(r.code, r.stderr):equals(0)
  local doc = json.decode(r.stdout)
  local covered = by(doc.nodes, "path", "covered")
  t:expect(covered ~= nil, r.stdout):equals(true)
  t:expect(covered.state):equals("proof")
  t:expect(covered.covers[1]):equals("docs/a.md#one")
  t:expect(#by(doc.nodes, "path", "bare").covers):equals(0)
end)

prova.test("specs backfill refuses a format it does not know, as owed does", {
  proves = "one --format reader: backfill, owed and attest refuse an unknown format alike",
}, function(t)
  -- No spec source: the path backfill answers itself, before any run reads the flag.
  local proj = t:tempdir("nospec") .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/a_test.lua", 'prova.test("a", {}, function(t) t:expect(1):equals(1) end)\n')
  for _, argv in ipairs({ { "specs", "backfill", "--format", "yaml" }, { "owed", "--format", "yaml" } }) do
    local r = verb(proj, argv)
    t:expect(r.code, r.stdout):equals(78)
    t:expect(r.stderr):contains('unknown format "yaml"')
  end
end)
