--- `prova.infra(msg)` marks a failed node's cause as the environment's, by value: the JSON event says
--- `cause = "infra"` and its line, so a gate tells an infra red from a real one without reading
--- prova's words (E m/11669, L m/11668). Only that call sets it: a proof's own error() and a failed
--- assertion are never infra, and the node is `failed` either way. A proof that pcalls prova.infra and
--- re-raises the same value still says infra: it passes the cause on, deliberately (D m/11799).

local sandbox = prova.fixture("infra-sandbox", Scope.File, function(ctx)
	local proj = ctx:tempdir() .. "/pkg"
	fs.mkdir(proj .. "/proofs")
	fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
	fs.write(proj .. "/proofs/causes_test.lua", [[
prova.test("the toolchain can't run", function(t) prova.infra("cargo metadata failed: error: offline\nmore") end)
prova.test("a proof's own error", function(t) error("a bug in the proof") end)
prova.test("a failed assertion", function(t) t:expect(1):equals(2) end)
prova.test("a message that quotes infra", function(t) t:expect(1, "child said: [prova.infra] x"):equals(2) end)
prova.test("an error that re-raises infra's words", function(t) error("infra: cargo metadata failed: error: offline") end)
prova.test("a proof spoofing the old mark", function(t) error("[prova.infra] spoof") end)
prova.test("a proof passing infra's own error on", function(t)
	local ok, e = pcall(prova.infra, "toolchain gone: error: no rustc\nmore")
	error(e, 0)
end)
]])
	return proj
end)

prova.test("only prova.infra marks a failure's cause as infra, with its first line", function(t)
	local proj = t:use(sandbox)
	local r = shell.run(prova.bin .. " --format json", { cwd = proj })
	t:expect(r.code, "red, as ever"):never():equals(0)
	local by = {}
	for line in r.stdout:gmatch("[^\n]+") do
		local ok, e = pcall(json.decode, line)
		if ok and type(e) == "table" and e.type == "node_finished" then by[e.path] = e end
	end
	local infra = by["the toolchain can't run"] or {}
	t:expect(infra.outcome, "still failed"):equals("failed")
	t:expect(infra.cause, "infra, by value"):equals("infra")
	t:expect(infra.cause_line, "its first line"):equals("cargo metadata failed: error: offline")
	-- Re-raising the SAME value passes the cause on, deliberately (D m/11799): still infra.
	local passed = by["a proof passing infra's own error on"] or {}
	t:expect(passed.cause, "re-raised by value, still infra"):equals("infra")
	t:expect(passed.cause_line, "with its own first line"):equals("toolchain gone: error: no rustc")
	-- Typed, never textual (D m/11771): a message that carries infra's words is still a plain red.
	for _, name in ipairs({ "a proof's own error", "a failed assertion", "a message that quotes infra",
		"an error that re-raises infra's words", "a proof spoofing the old mark" }) do
		local e = by[name] or {}
		t:expect(e.outcome, name):equals("failed")
		t:expect(e.cause == nil or e.cause == json.null, name .. " is never infra"):equals(true)
	end
end)

prova.test("a fixture that failed as infra stays infra for every later use of its memoized failure", {
	proves = "herald gate 18c4443a8983: a File fixture called prova.infra; its first user said cause infra and its second, replaying the memoized failure, said none, so an environment's failure read as a red. The replay carries the cause and the kind.",
}, function(t)
	local proj = t:tempdir() .. "/pkg"
	fs.mkdir(proj .. "/proofs")
	fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
	fs.write(proj .. "/proofs/shared_test.lua", [[
local bin = prova.fixture("the-binary", Scope.File, function() prova.infra("no release at 1.2.3: move the pin") end)
prova.test("first use", function(t) t:use(bin) end)
prova.test("second use", function(t) t:use(bin) end)
]])
	local r = shell.run(prova.bin .. " --format json", { cwd = proj })
	local by = {}
	for line in r.stdout:gmatch("[^\n]+") do
		local ok, e = pcall(json.decode, line)
		if ok and type(e) == "table" and e.type == "node_finished" then by[e.path] = e end
	end
	for _, name in ipairs({ "first use", "second use" }) do
		local e = by[name] or {}
		t:expect(e.outcome, name):equals("failed")
		t:expect(e.cause, name .. " is infra"):equals("infra")
		t:expect(e.cause_line, name .. " names the cause"):contains("no release at 1.2.3")
	end
	t:expect(by["second use"].cause_line, "the replay says it is one"):contains("memoized")
end)
