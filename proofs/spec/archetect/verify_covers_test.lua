--- `archetect.verify{ covers = ... }`: a render-shape check backs a claim, like any test. One
--- string or list covers every check the call registers; a table keyed by check names each one's
--- own. Proven through `prova specs backfill` and `prova attest` in a child package that renders a
--- one-file archetype, the way an archetype repository's suite does.

local function project(t, covers_lua)
  local root = t:tempdir()
  local arch = root .. "/arch"
  fs.mkdir(arch .. "/contents")
  fs.write(arch .. "/archetype.yaml", '---\ndescription: "covers probe"\nrequires:\n  archetect: "3.0.0"\n')
  fs.write(arch .. "/archetype.lua", 'directory.render("contents", Context.new())\n')
  fs.write(arch .. "/contents/README.md", "rendered\n")
  local proj = root .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.mkdir(proj .. "/docs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[[specs.source]]\ntype = "directory"\npath = "docs"\n')
  fs.write(proj .. "/docs/archetype.md", [[
# Archetype

<!-- claim: layout -->
A render lays out the README.

<!-- claim: clean -->
A render leaves no template markers.
]])
  fs.write(proj .. "/proofs/archetype_test.lua", string.format([[
archetect.verify{ source = %q, expected_files = { "README.md" }, covers = %s }
]], arch, covers_lua))
  return proj
end

local function run(proj, args)
  return shell.run(prova.bin .. " " .. args, { cwd = proj, merge_stderr = true })
end

prova.test("one covers backs a claim with every check the call registers", function(t)
  local proj = project(t, '"docs/archetype.md#layout"')
  t:expect(run(proj, "").code):equals(0)
  local a = run(proj, "attest docs/archetype.md#layout")
  t:expect(a.code, a.stdout):equals(0)
  local b = run(proj, "specs backfill")
  t:expect(b.stdout, "no verify check is left unbacked"):never():contains("archetype ›")
end)

prova.test("covers keyed by check backs each claim with its own check", {
  proves = "a layout check and a fully-rendered check answer to different claims",
}, function(t)
  local proj = project(t, '{ layout = "docs/archetype.md#layout", fully_rendered = "docs/archetype.md#clean" }')
  t:expect(run(proj, "").code):equals(0)
  t:expect(run(proj, "attest docs/archetype.md#layout").code):equals(0)
  t:expect(run(proj, "attest docs/archetype.md#clean").code):equals(0)
  local l = run(proj, "--list")
  t:expect(l.code, l.stdout):equals(0)
end)

prova.test("a covers key that names no check is refused, naming the checks", function(t)
  local proj = project(t, '{ layuot = "docs/archetype.md#layout" }')
  local r = run(proj, "")
  t:expect(r.code):never():equals(0)
  t:expect(r.stdout):contains("covers.layuot names no check")
end)
