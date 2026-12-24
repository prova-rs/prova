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
		t:expect(r.stdout, "and what it then ended"):contains("The run then ended its line")
		t:expect(strays.alive("sleep", token), "prova ended it once it was named"):equals(false)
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

	g:test("a project that doesn't ask has no row and isn't red, and what its run left is still ended", function(t)
		local token = leftover(t)
		local r = run(t, "unasked", "", "sleep " .. token .. " >/dev/null 2>&1 &")
		t:expect(r.code, r.stdout):equals(0)
		t:expect(r.stdout):never():contains(ROW)
		t:expect(r.stdout, "what it ended is said"):contains("The run then ended its line")
		t:expect(strays.alive("sleep", token), "ended at the run's end"):equals(false)
	end)
end)

prova.group("a run ends every group its run led", {
	requires = { "unix" },
	covers = "docs/design/manifest.md#a-run-ends-every-group-it-led",
	tags = { "claim:manifest/a-run-ends-every-group-it-led" },
}, function(g)
	--- A package whose one proof starts a sleeper leading a group of its own, then holds unbounded.
	local function holding(t, token)
		local start = ("perl -e 'setpgrp(0,0); exec \"sleep\", \"%s\"' >/dev/null 2>&1 & sleep 120"):format(token)
		local proof = ('prova.test("holds", function(t)\n  shell.run(%q)\nend)\n'):format(start)
		return scaffold.package(t, { name = "killed", manifest = '[run]\nproofs = ["proofs"]\n', proofs = { ["hold_test.lua"] = proof } })
	end

	g:test("kill -9 on prova mid-test still ends a child that leads its own group", function(t)
		local token = leftover(t)
		local inner = shell.spawn({ prova.bin }, { cwd = holding(t, token) })
		t:defer(function() inner:wait() end)
		local up = false
		for _ = 1, 150 do
			if strays.alive("sleep", token) then up = true break end
			shell.run("sleep 0.1")
		end
		t:expect(up, "the sleeper is running in its own group"):is_true()
		shell.run("kill -9 " .. inner.pid)
		local gone = false
		for _ = 1, 150 do
			if not strays.alive("sleep", token) then gone = true break end
			shell.run("sleep 0.1")
		end
		t:expect(gone, "the reaper ended the run's line, not only the groups it leased"):is_true()
	end)

	g:test("a run that left no one to end it is ended by the next run's start", function(t)
		local token = leftover(t)
		-- Linux keeps it in /proc/stat; a pipeline's status is its last command's, so `sysctl … | sed`
		-- cannot fall through to it, and each host is asked its own way.
		local boot
		if fs.exists("/proc/stat") then
			boot = fs.read("/proc/stat"):match("\nbtime (%d+)") or ""
		else
			boot = shell.run("sysctl -n kern.boottime | sed -E 's/^[{] sec = ([0-9]+),.*/\\1/'").stdout:gsub("%s+", "")
		end
		t:expect(boot, "the host says when it booted"):matches("^%d+$")
		-- The record of a run whose runner is gone, this boot, and a program of ours it left, marked as that run's.
		local run = "zz" .. token:gsub("%.", "")
		local data = t:tempdir("data")
		fs.mkdir(data .. "/prova/runs")
		fs.write(data .. "/prova/runs/" .. run .. ".toml",
			('schema = 1\nrun = "%s"\nboot = %s\nrunner_pid = 999999\nrunner_id = 1\n'):format(run, boot))
		local pidfile = t:tempdir("left") .. "/pid"
		-- `$!` names the pipeline's last: `prova reap`, which waits on its stdin.
		local left = ("sleep %s 2>/dev/null </dev/null | env %s=%s:0 %s reap >/dev/null 2>&1 & echo $! > %s"):format(
			token, "PROVA_RUN_MARKS", run, prova.bin, pidfile)
		shell.run({ "sh", "-c", left })
		local pid = fs.read(pidfile):gsub("%s+", "")
		local function running() return shell.run({ "ps", "-p", pid }, { check = false }).code == 0 end
		t:defer(function() if running() then shell.run({ "kill", "-9", pid }, { check = false }) end end)
		t:expect(running(), "what the lost run left runs"):is_true()

		local proj = scaffold.package(t, { name = "next", proofs = { ["ok_test.lua"] = 'prova.test("ok", function() end)\n' } })
		local r = shell.run({ prova.bin }, { cwd = proj, merge_stderr = true, timeout = "60s", env = { XDG_DATA_HOME = data } })
		t:expect(r.code, r.stdout):equals(0)
		t:expect(r.stdout, "it says whose it ended"):contains("run " .. run .. " ended before its end")
		t:expect(running(), "the next start ended it"):is_false()
		t:expect(fs.exists(data .. "/prova/runs/" .. run .. ".toml"), "and retired its record"):is_false()
	end)
end)
