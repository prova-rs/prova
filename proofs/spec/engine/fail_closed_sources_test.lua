--- The spec chain fails closed: a gate that reads prose must not pass when the prose is gone, or
--- when a proof's `covers` names nothing prova can read.

local function package(t, opts)
  local proj = t:tempdir("pkg") .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[[specs.source]]\ntype = "directory"\npath = "docs/design"\n')
  if opts.docs then
    fs.mkdir(proj .. "/docs/design")
    fs.write(proj .. "/docs/design/a.md", "# A\n\n<!-- claim: one -->\nOne.\n")
  end
  fs.write(proj .. "/proofs/a_test.lua", opts.proofs or [[
prova.test("one", { covers = "docs/design/a.md#one" }, function(t) t:expect(1):equals(1) end)
]])
  return proj
end

local function verb(proj, argv)
  local cmd = { prova.bin }
  for _, a in ipairs(argv) do cmd[#cmd + 1] = a end
  return shell.run(cmd, { cwd = proj, merge_stderr = true })
end

prova.test("a declared spec source that is missing is red in attest, specs and owed", {
  covers = "docs/design/manifest.md#missing-spec-source-is-red",
}, function(t)
  local proj = package(t, { docs = false })
  for _, argv in ipairs({ { "attest" }, { "specs" }, { "owed" } }) do
    local r = verb(proj, argv)
    t:expect(r.code, argv[1] .. " refuses"):never():equals(0)
    t:expect(r.stdout, argv[1] .. " names the source"):contains("declared spec source `docs/design` does not exist")
    t:expect(r.stdout, argv[1] .. " never reads it as nothing declared"):never():contains("no claims declared")
  end
  t:expect(verb(proj, { "owed" }).stdout, "owed lists it with its account"):contains("MALFORMED")
end)

prova.test("with the source present, the same package attests", {
  covers = "docs/design/manifest.md#missing-spec-source-is-red",
}, function(t)
  local proj = package(t, { docs = true })
  t:expect(verb(proj, {}).code, "the run"):equals(0)
  local r = verb(proj, { "attest" })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("1 of 1 attested")
end)

prova.test("covers in a scheme prova does not read backs nothing", {
  covers = "docs/design/manifest.md#unread-scheme-backs-nothing",
}, function(t)
  local proj = package(t, { docs = true, proofs = [[
prova.test("unread", { covers = "anything:x" }, function(t) t:expect(1):equals(1) end)
prova.test("ticket", { covers = "jira:PROVA-1" }, function(t) t:expect(1):equals(1) end)
prova.test("one", { covers = "docs/design/a.md#one" }, function(t) t:expect(1):equals(1) end)
]] })
  local r = verb(proj, { "specs", "backfill" })
  t:expect(r.code, "backfill gates"):equals(1)
  t:expect(r.stdout):contains("UNBACKED  unread")
  t:expect(r.stdout, "a ticket stays opaque, and backed"):never():contains("UNBACKED  ticket")
  t:expect(r.stdout, "a claim backs its proof"):never():contains("UNBACKED  one")
  t:expect(r.stdout):contains("1 unbacked")

  local o = verb(proj, { "owed" })
  t:expect(o.stdout):contains("DANGLING  anything:x")
  t:expect(o.stdout, "it names the schemes prova reads"):contains("jira, junit, http, https, github")
  t:expect(o.stdout, "a ticket is never dangling"):never():contains("DANGLING  jira:PROVA-1")
end)
