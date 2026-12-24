--- `[spawns]`: which of the programs a project names each proof file starts, recorded by the run and held to the
--- committed `.prova/baselines/spawns.json` (docs/design/manifest.md#spawns). A standard that counts proofs booting a
--- daemon of their own reads that file at a checkout, with no run of its own. Run through `prova.bin` in a sandbox
--- package, where `fabricd` is a script of the package's own.

local scaffold = require("scaffold")

local ROW = "spawns as committed"
local FILE = ".prova/baselines/spawns.json"

local MANIFEST = '[run]\nproofs = ["proofs"]\n\n[spawns]\nprograms = ["fabricd"]\n'

--- A proof that starts the package's own `fabricd` by argv, then a shell line, then `sh` itself.
local BOOTS = [[
prova.test("boots one", function(t)
  shell.run({ prova.root .. "/bin/fabricd", "run" })
  shell.run("true")
end)
]]

local QUIET = 'prova.test("starts nothing it names", function(t)\n  shell.run("true")\nend)\n'

local function package(t, name, proofs, manifest)
	local proj = scaffold.package(t, { name = name, manifest = manifest or MANIFEST, proofs = proofs })
	fs.mkdir(proj .. "/bin")
	fs.write(proj .. "/bin/fabricd", "#!/bin/sh\nexit 0\n")
	shell.run({ "chmod", "+x", proj .. "/bin/fabricd" })
	return proj
end

local function run(proj, ...)
	return shell.run({ prova.bin, ... }, { cwd = proj, merge_stderr = true, timeout = "60s" })
end

local function record(proj)
	return json.decode(fs.read(proj .. "/" .. FILE))
end

prova.group("a run keeps which programs each proof starts", {
	requires = { "unix" },
	covers = "docs/design/manifest.md#spawns",
	tags = { "claim:manifest/spawns" },
}, function(g)
	g:test("the first run writes the record and is red until it is committed; the next is green", function(t)
		local proj = package(t, "first", { ["boot_test.lua"] = BOOTS, ["quiet_test.lua"] = QUIET })
		local r = run(proj)
		t:expect(r.code, r.stdout):equals(1)
		t:expect(r.stdout):contains(ROW)
		t:expect(r.stdout):contains("isn't committed yet")
		t:expect(r.stdout):contains("proofs/boot_test.lua starts fabricd")
		t:expect(r.stdout, "the fix"):contains("Commit that file")
		local rec = record(proj)
		t:expect(rec.schema):equals(1)
		t:expect(rec.files["proofs/boot_test.lua"], "by its basename, once"):equals({ "fabricd" })
		t:expect(rec.files["proofs/quiet_test.lua"], "a proof that starts none has no row"):equals(nil)
		local again = run(proj)
		t:expect(again.code, again.stdout):equals(0)
		t:expect(again.stdout):matches("PASS  run [^\n]*" .. ROW)
	end)

	g:test("a proof that stops starting a program is red, named, and the record is rewritten", function(t)
		local proj = package(t, "stops", { ["boot_test.lua"] = BOOTS })
		run(proj)
		fs.write(proj .. "/proofs/boot_test.lua", QUIET)
		local r = run(proj)
		t:expect(r.code, r.stdout):equals(1)
		t:expect(r.stdout):contains("proofs/boot_test.lua no longer starts fabricd")
		t:expect(next(record(proj).files), "an empty record is none, never absent"):equals(nil)
		t:expect(run(proj).code):equals(0)
	end)

	g:test("a selection judges no file it left partly unrun, so the committed row stands", function(t)
		local both = BOOTS .. 'prova.test("another", function(t) end)\n'
		local proj = package(t, "selected", { ["boot_test.lua"] = both })
		run(proj)
		fs.write(proj .. "/proofs/boot_test.lua", QUIET .. 'prova.test("another", function(t) end)\n')
		local r = run(proj, "-k", "another")
		t:expect(r.code, r.stdout):equals(0)
		t:expect(record(proj).files["proofs/boot_test.lua"], "kept"):equals({ "fabricd" })
	end)

	g:test("a proof file with a red in it is not judged", function(t)
		local proj = package(t, "red", { ["boot_test.lua"] = BOOTS })
		run(proj)
		fs.write(proj .. "/proofs/boot_test.lua", 'prova.test("fails", function(t) t:expect(1):equals(2) end)\n')
		local r = run(proj)
		t:expect(r.stdout, "the proof's own red"):contains("1 failed")
		t:expect(r.stdout):matches("PASS  run [^\n]*" .. ROW)
		t:expect(record(proj).files["proofs/boot_test.lua"]):equals({ "fabricd" })
	end)

	g:test("what a suite-scoped fixture starts is the fixture's, never the file that asked first", function(t)
		local shared = [[
local swarm = prova.fixture("swarm", Scope.Suite, function(ctx)
  shell.run({ prova.root .. "/bin/fabricd", "run" })
  return true
end)
prova.test("uses it", function(t) t:use(swarm) end)
]]
		local proj = package(t, "shared", { ["a_test.lua"] = shared })
		run(proj)
		local files = record(proj).files
		t:expect(files["fixture swarm"]):equals({ "fabricd" })
		t:expect(files["proofs/a_test.lua"]):equals(nil)
	end)

	g:test("a run of every file says a fixture that no longer starts one; a run of some files keeps its row", function(t)
		local shared = [[
local swarm = prova.fixture("swarm", Scope.Suite, function(ctx)
  shell.run({ prova.root .. "/bin/fabricd", "run" })
  return true
end)
prova.test("uses it", function(t) t:use(swarm) end)
]]
		local proj = package(t, "fixture-stops", { ["a_test.lua"] = shared, ["b_test.lua"] = QUIET })
		run(proj)
		fs.write(proj .. "/proofs/a_test.lua", QUIET)
		local some = run(proj, "proofs/b_test.lua")
		t:expect(some.code, some.stdout):equals(0)
		t:expect(record(proj).files["fixture swarm"], "kept by a run of some files"):equals({ "fabricd" })
		local every = run(proj)
		t:expect(every.code, every.stdout):equals(1)
		t:expect(every.stdout):contains("fixture swarm no longer starts fabricd")
		t:expect(record(proj).files["fixture swarm"], "dropped"):equals(nil)
		t:expect(run(proj).code):equals(0)
	end)

	g:test("a shell line's env or exec is passed over to the program it starts", function(t)
		local proj = package(t, "env-exec", {
			["boot_test.lua"] = 'prova.test("boots one", function(t)\n  shell.run("env A=1 " .. prova.root .. "/bin/fabricd run")\nend)\n',
		})
		run(proj)
		t:expect(record(proj).files["proofs/boot_test.lua"]):equals({ "fabricd" })
	end)

	g:test("a project that names no programs keeps no record and has no row", function(t)
		local proj = package(t, "unasked", { ["boot_test.lua"] = BOOTS }, '[run]\nproofs = ["proofs"]\n')
		local r = run(proj)
		t:expect(r.code, r.stdout):equals(0)
		t:expect(r.stdout):never():contains(ROW)
		t:expect(fs.exists(proj .. "/" .. FILE)):equals(false)
	end)
end)
