--- `[isolation] leaves_nothing`: a run ends only once nothing it started still runs
--- (docs/design/manifest.md#a-run-leaves-nothing-running). One host carried some thirty test backends up to five
--- days old, each in a process group of its own, so no group kill had reached them (2026-12-10). Run through
--- `prova.bin` in a sandbox package; each leftover is a `sleep` whose duration is this run's own.

local scaffold = require("scaffold")
local strays = require("strays")

local ROW = "leaves nothing running"

local function manifest(isolation)
	return '[run]\nproofs = ["proofs"]\n\n[isolation]\n' .. isolation .. "\n"
end

--- Run a package whose one proof runs `command`, under `isolation`.
local function run(t, name, isolation, command)
	local proof = ('prova.test("starts it", function(t)\n  shell.run(%q)\nend)\n'):format(command)
	local proj = scaffold.package(t, { name = name, manifest = manifest(isolation), proofs = { ["probe_test.lua"] = proof } })
	return shell.run({ prova.bin }, { cwd = proj, merge_stderr = true, timeout = "60s" })
end

--- A `sleep` left running in the background, ended with the proof.
local function leftover(t)
	local token = strays.duration("40.")
	t:defer(function() strays.reap("sleep", token) end)
	return token
end

prova.group("a run leaves nothing running", {
	requires = { "unix" },
	covers = "docs/design/manifest.md#a-run-leaves-nothing-running",
	tags = { "claim:manifest/a-run-leaves-nothing-running" },
}, function(g)
	g:test("a process left in its command's own group is a red of the run's, by its command and what started it", function(t)
		local token = leftover(t)
		local r = run(t, "left", "leaves_nothing = true", "sleep " .. token .. " >/dev/null 2>&1 &")
		t:expect(r.code, r.stdout):equals(1)
		t:expect(r.stdout, "the test itself passed"):contains("1 passed, 1 failed")
		t:expect(r.stdout):contains(ROW)
		t:expect(r.stdout, "the run's own leaf is no node to rerun"):never():contains("--node \"run")
		t:expect(r.stdout, "the process, by its command line"):matches("pid %d+: sleep " .. token:gsub("%.", "%%."))
		t:expect(r.stdout, "what started it"):contains("started by `sleep " .. token)
		t:expect(strays.alive("sleep", token), "prova named it and signalled nothing"):equals(true)
	end)

	g:test("one that moved to a group of its own, its parent gone, is still found by the run's mark", function(t)
		local token = leftover(t)
		-- `prova reap` waits on its stdin: a program of ours, whose environment the kernel shows (macOS hides its own).
		local moved = ("set -m; (sleep %s | %s reap) >/dev/null 2>&1 &"):format(token, prova.bin)
		local r = run(t, "moved", "leaves_nothing = true", moved)
		t:expect(r.code, r.stdout):equals(1)
		t:expect(r.stdout):matches("pid %d+: [^\n]*reap, started by `set %-m")
	end)

	g:test("after it alone was red, --last-failed runs everything: no test's selection asks it", function(t)
		local token = leftover(t)
		local proof = ('prova.test("starts it", function(t)\n  shell.run(%q)\nend)\n'):format("sleep " .. token .. " >/dev/null 2>&1 &")
		local proj = scaffold.package(t, { name = "again", manifest = manifest("leaves_nothing = true"), proofs = { ["probe_test.lua"] = proof } })
		t:expect(shell.run({ prova.bin }, { cwd = proj, merge_stderr = true, timeout = "60s" }).code):equals(1)
		local r = shell.run({ prova.bin, "--last-failed" }, { cwd = proj, merge_stderr = true, timeout = "60s" })
		t:expect(r.stdout):contains("starts it")
		t:expect(r.stdout):contains("running everything")
	end)

	g:test("one that ends by itself within the bound is waited for, and the run is green", function(t)
		local r = run(t, "ending", "leaves_nothing = true", "sleep 0.4 >/dev/null 2>&1 &")
		t:expect(r.code, r.stdout):equals(0)
		t:expect(r.stdout, "a green run says it was asked"):matches("PASS  run [^\n]*" .. ROW)
		t:expect(r.stdout):contains("2 passed, 0 failed")
	end)

	g:test("one excepted by its words and a reason is not said", function(t)
		local token = leftover(t)
		local allowed = 'leaves_nothing = true\n[isolation.may_outlive]\n"sleep ' .. token .. '" = "this row leaves it"'
		local r = run(t, "excepted", allowed, "sleep " .. token .. " >/dev/null 2>&1 &")
		t:expect(r.code, r.stdout):equals(0)
	end)

	g:test("an exception without its reason is refused before anything runs", function(t)
		local r = run(t, "reasonless", 'leaves_nothing = true\n[isolation.may_outlive]\nserver = ""', "true")
		t:expect(r.code, r.stdout):equals(78)
		t:expect(r.stdout):contains("why it may outlive a run")
		t:expect(r.stdout, "nothing ran"):never():contains("starts it")
	end)

	g:test("a project that doesn't ask is told nothing, and its children carry no mark", function(t)
		local token = leftover(t)
		local command = "sleep " .. token .. ' >/dev/null 2>&1 & printf "%s" "$PROVA_RUN_MARKS" > marks.txt'
		local proof = ("prova.test(\"starts it\", function(t)\n  shell.run(%q, { cwd = prova.root })\nend)\n"):format(command)
		local proj = scaffold.package(t, { name = "unasked", manifest = '[run]\nproofs = ["proofs"]\n', proofs = { ["probe_test.lua"] = proof } })
		local r = shell.run({ prova.bin }, { cwd = proj, merge_stderr = true, timeout = "60s", env = { PROVA_RUN_MARKS = "" } })
		t:expect(r.code, r.stdout):equals(0)
		t:expect(r.stdout):never():contains(ROW)
		t:expect(fs.read(proj .. "/marks.txt")):equals("")
	end)
end)
