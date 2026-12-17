--- `prova specs backfill` — the reverse of `owed`. `owed` finds claims no proof covers (prose owed a
--- test); backfill finds proofs no claim backs (a test owed a spec). A red→green worklist that
--- GATES — exit non-zero while any proof is unbacked — so an agent can drive spec-coverage to
--- complete. It NEVER writes the spec: it names the proof and the agent infers the claim, because an
--- auto-stubbed `<!-- claim -->` would be vacuous prose — the exact "empty green" `falsify` exists to
--- catch, one lane over.

local function mkpkg(ctx, body)
  local proj = ctx:tempdir() .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.mkdir(proj .. "/docs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[[specs.source]]\ntype = "directory"\npath = "docs"\n')
  fs.write(proj .. "/proofs/widget_test.lua", body)
  return proj
end

prova.test("backfill lists proofs no claim backs and gates; a proof with `covers` is not listed",
  function(t)
  local proj = mkpkg(t, [[
prova.test("the backed one", { covers = "docs/x.md#thing" }, function(t) t:expect(1):equals(1) end)
prova.test("the unbacked one", function(t) t:expect(1):equals(1) end)
]])
  local r = shell.run(prova.bin .. " specs backfill", { cwd = proj, merge_stderr = true })
  t:expect(r.code, "an unbacked proof is a red condition"):equals(1)
  t:expect(r.stdout, "the unbacked proof is named"):contains("the unbacked one")
  t:expect(r.stdout, "a proof with `covers` is backed, not listed"):never():contains("the backed one")
end)

prova.test("backfill is COMPLETE when every proof is backed — exit 0, nothing owed", function(t)
  local proj = mkpkg(t, [[
prova.test("one", { covers = "docs/x.md#a" }, function(t) t:expect(1):equals(1) end)
prova.test("two", { covers = "docs/x.md#b" }, function(t) t:expect(1):equals(1) end)
]])
  local r = shell.run(prova.bin .. " specs backfill", { cwd = proj, merge_stderr = true })
  t:expect(r.code, "all backed ⇒ complete"):equals(0)
  t:expect(r.stdout):contains("every proof is backed")
end)

prova.test("backfill writes nothing — it is a read-only gate, never a spec generator", {
  proves = "auto-stubbing an anchor for every unbacked proof would manufacture vacuous prose; the \
worklist names the gap and the human writes the claim that means something",
}, function(t)
  local proj = mkpkg(t, [[
prova.test("bare", function(t) t:expect(1):equals(1) end)
]])
  local r = shell.run(prova.bin .. " specs backfill", { cwd = proj, merge_stderr = true })
  t:expect(r.code):equals(1)
  -- A read-only discovery: no run artifacts, no IDE wiring, and above all no fabricated spec doc.
  t:expect(fs.exists(proj .. "/.luarc.json"), "backfill does not wire the IDE"):equals(false)
  t:expect(fs.exists(proj .. "/.prova/var"), "backfill records no run state"):equals(false)
  t:expect(#fs.glob(proj .. "/docs", "**/*"), "backfill fabricates no spec doc"):equals(0)
end)

-- A dependency package that declares proofs on the consumer's behalf (a standards package's
-- `require("standards").check {}`) answers for its rules in its own repository, against its own
-- spec. Its rows are not the consumer's to back: listing them made every adopter's backfill red
-- until it text-matched the package's group name away, which breaks when the group is renamed.
local function mkconsumer(ctx)
  local proj = ctx:tempdir() .. "/consumer"
  fs.mkdir(proj .. "/proofs")
  fs.mkdir(proj .. "/standards")
  fs.mkdir(proj .. "/docs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[dependencies]\nstandards = "./standards"\n\n[[specs.source]]\ntype = "directory"\npath = "docs"\n')
  fs.write(proj .. "/standards/init.lua", [[
return {
  check = function()
    prova.group("the standards", function(g)
      g:test("a rule the package owns", function(t) t:expect(1):equals(1) end)
    end)
  end,
}
]])
  fs.write(proj .. "/proofs/repo_test.lua", [[
require("standards").check()
prova.test("the consumer's own proof", function(t) t:expect(1):equals(1) end)
]])
  return proj
end

prova.test("backfill leaves out the proofs a dependency package declares, and says how many", function(t)
  local proj = mkconsumer(t)
  local r = shell.run(prova.bin .. " specs backfill", { cwd = proj, merge_stderr = true })
  t:expect(r.code, "the consumer's own unbacked proof still gates"):equals(1)
  t:expect(r.stdout, "the consumer's own proof is named"):contains("the consumer's own proof")
  t:expect(r.stdout, "a package's rule is not the consumer's to back"):never():contains("UNBACKED  the standards")
  t:expect(r.stdout, "what was left out is said, by package"):contains("1 declared by dependency package `standards`")
end)

prova.test("backfill is complete when only a dependency package's proofs are unbacked", function(t)
  local proj = mkconsumer(t)
  fs.write(proj .. "/proofs/repo_test.lua", [[
require("standards").check()
prova.test("the consumer's own proof", { covers = "docs/x.md#a" }, function(t) t:expect(1):equals(1) end)
]])
  local r = shell.run(prova.bin .. " specs backfill", { cwd = proj, merge_stderr = true })
  t:expect(r.code, "a package's rows alone do not gate"):equals(0)
  t:expect(r.stdout):contains("every proof is backed")
end)
