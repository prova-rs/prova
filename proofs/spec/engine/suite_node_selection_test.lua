--- `--node <name>` selects a test by the name it was declared with, whether or not its directory has a
--- `suite.lua`. A suite's member files load under a group named for each file, so a member test's path
--- is `<file> › <name>`; an adopter who typed the name they wrote got "selection matched nothing" and had
--- to learn the file prefix from a listing. The qualified path still works, and is what reports print.

local function mkpkg(ctx)
  local proj = ctx:tempdir() .. "/pkg"
  fs.mkdir(proj .. "/proofs/quality")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/quality/suite.lua", '-- a suite: its members load under one group per file\n')
  fs.write(proj .. "/proofs/quality/lint.prova.lua", [[
prova.test("the linter finds nothing", function(t) t:expect(1):equals(1) end)
prova.group("formatting", function(g)
  g:test("is stable", function(t) t:expect(1):equals(1) end)
end)
]])
  fs.write(proj .. "/proofs/quality/other.prova.lua", [[
prova.test("something else", function(t) t:expect(1):equals(1) end)
]])
  return proj
end

prova.test("--node selects a suite member's test by its bare name", function(t)
  local proj = mkpkg(t)
  local r = shell.run(prova.bin .. " --node 'the linter finds nothing'", { cwd = proj, merge_stderr = true })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "exactly the named test ran"):contains("1 passed")
  t:expect(r.stdout, "its siblings did not"):never():contains("something else")
end)

prova.test("--node selects a grouped member test by its path within the file", function(t)
  local proj = mkpkg(t)
  local r = shell.run(prova.bin .. " --node 'formatting › is stable'", { cwd = proj, merge_stderr = true })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("1 passed")
end)

prova.test("the file-qualified path still selects, as reports print it", function(t)
  local proj = mkpkg(t)
  local r = shell.run(prova.bin .. " --node 'lint.prova › the linter finds nothing'", { cwd = proj, merge_stderr = true })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("1 passed")
end)

prova.test("a bare name runs the same-named test in every member file", {
  proves = "a bare name drops only the file group, so it is ambiguous across members by design: each match runs, as -k would, and the report's qualified path tells them apart",
}, function(t)
  local proj = mkpkg(t)
  fs.write(proj .. "/proofs/quality/other.prova.lua", [[
prova.test("something else", function(t) t:expect(1):equals(1) end)
prova.test("the linter finds nothing", function(t) t:expect(1):equals(1) end)
]])
  local r = shell.run(prova.bin .. " --node 'the linter finds nothing'", { cwd = proj, merge_stderr = true })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "both members' tests ran"):contains("2 passed")
end)
