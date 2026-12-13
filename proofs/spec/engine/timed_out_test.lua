--- `prova.timed_out(err)`: a wait's timeout is told by its error's type, with the bound that passed, never by its
--- words (docs/design/agent-ergonomics.md#a-timeout-is-told-by-kind; O's ask for a simulator that must tell a silent
--- world from one that ended). Each wait here is bounded at a few hundred milliseconds and nothing ever answers it.

local sandbox = prova.fixture("timed-out-sandbox", Scope.File, function(ctx)
	local proj = ctx:tempdir() .. "/pkg"
	fs.mkdir(proj .. "/proofs")
	fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
	fs.write(proj .. "/proofs/waits_test.lua", [[
local function says(name, wait)
	prova.test(name, function(t)
		local ok, e = pcall(wait, t)
		t:expect(ok, "it fails"):equals(false)
		t:expect("<" .. tostring(prova.timed_out(e)) .. ">", tostring(e)):equals(name:match("<.->"))
	end)
end
local function silent(t) return stdio.spawn(t, { cmd = { "sleep", "20" }, framing = "line" }) end
local function ended(t) return stdio.spawn(t, { cmd = { "true" }, framing = "line" }) end
local function listener(t) return socket.listen(t, { addr = "tcp://127.0.0.1:0", framing = "line" }) end

says("stdio recv <timeout>", function(t) silent(t):recv({ timeout = "200ms" }) end)
says("stdio expect <timeout>", function(t) silent(t):expect("ready", { timeout = "200ms" }) end)
says("stdio wait <timeout>", function(t) silent(t):wait({ timeout = "200ms" }) end)
says("stdio recv of an ended stream <nil>", function(t) ended(t):recv({ timeout = "10s" }) end)
says("stdio expect of an ended stream <nil>", function(t) ended(t):expect("ready", { timeout = "10s" }) end)
says("socket accept <timeout>", function(t) listener(t):accept({ timeout = "200ms" }) end)
says("socket recv <timeout>", function(t)
	socket.connect(t, { addr = listener(t).addr, framing = "line" }):recv({ timeout = "200ms" })
end)
says("http request <timeout>", function(t)
	http.get("http://" .. listener(t).addr:gsub("^tcp://", "") .. "/", { timeout = "200ms" })
end)
says("http client wait_for <timeout>", function()
	http.client({ base_url = "http://127.0.0.1:1" }):wait_for("/", { timeout = "200ms", every = "50ms" })
end)
says("websocket recv <timeout>", function(t)
	websocket.connect(t, { url = websocket.mock(t).url }):recv({ timeout = "200ms" })
end)
local function screen(t, cmd) return terminal.spawn(t, { cmd = cmd }) end
says("terminal expect <timeout>", function(t) screen(t, { "cat" }):expect("ready", { timeout = "200ms" }) end)
-- Sooner than the quiet window, so nothing settles in time however slow the host is.
says("terminal wait_stable <timeout>", function(t) screen(t, { "cat" }):wait_stable({ timeout = "100ms" }) end)
says("terminal wait <timeout>", function(t) screen(t, { "cat" }):wait({ timeout = "200ms" }) end)
-- The `docker` on this run's PATH is a stand-in that says nothing: a wedged builder, with no daemon asked.
says("docker.build <first_byte>", function() docker.build({ tag = "never", context = ".", first_byte = "300ms" }) end)
says("http refused <nil>", function() http.get("http://127.0.0.1:1/", { timeout = "10s" }) end)
says("http wait_for <timeout>", function()
	http.wait_for("http://127.0.0.1:1/", { timeout = "200ms", every = "50ms" })
end)
says("grpc wait_for <timeout>", function() grpc.wait_for("http://127.0.0.1:1", { timeout = "200ms", every = "50ms" }) end)
says("retry <timeout>", function() prova.retry(function() end, { timeout = "200ms", every = "50ms" }) end)
says("retry answered late <timeout>", function()
	prova.retry(function() prova.sleep(300) return true end, { timeout = "100ms" })
end)
says("barrier <timeout>", function() prova.barrier("timed-out-row", 2, { timeout = "200ms" }) end)
says("shell.run <timeout>", function() shell.run({ "sleep", "20" }, { timeout = "200ms" }) end)
says("shell.run <idle_timeout>", function() shell.run({ "sleep", "20" }, { timeout = "15s", idle_timeout = "300ms" }) end)
says("shell.run <first_byte>", function() shell.run({ "sleep", "20" }, { timeout = "15s", first_byte = "300ms" }) end)
says("shell.run of a command that fails <nil>", function() shell.run({ "false" }, { check = true, timeout = "10s" }) end)
says("re-raised by value <timeout>", function(t)
	local _, e = pcall(function() silent(t):recv({ timeout = "200ms" }) end)
	error(e, 0)
end)
says("re-raised by its words <nil>", function(t)
	local _, e = pcall(function() silent(t):recv({ timeout = "200ms" }) end)
	error(tostring(e), 0)
end)
says("infra <nil>", function() prova.infra("recv: timed out after 5s") end)
prova.test("no error at all", function(t) t:expect(prova.timed_out(nil)):equals(nil) end)
prova.test("the words are what they were", function(t)
	local _, e = pcall(function() silent(t):recv({ timeout = "200ms" }) end)
	t:expect(tostring(e)):contains("runtime error: recv: timed out after 200ms")
end)
]])
	fs.write(proj .. "/Dockerfile", "FROM scratch\n")
	fs.mkdir(proj .. "/bin")
	fs.write(proj .. "/bin/docker", "#!/bin/sh\nexec sleep 20\n")
	shell.run({ "chmod", "+x", proj .. "/bin/docker" }, { check = true })
	return proj
end)

prova.test("every wait's timeout names the bound that passed, and nothing else does", {
	requires = { "unix" },
	covers = "docs/design/agent-ergonomics.md#a-timeout-is-told-by-kind",
	tags = { "claim:agent-ergonomics/a-timeout-is-told-by-kind" },
}, function(t)
	local proj = t:use(sandbox)
	local r = shell.run({ prova.bin }, { cwd = proj, merge_stderr = true, timeout = "120s",
		env = { PATH = proj .. "/bin:" .. os.getenv("PATH") } })
	t:expect(r.code, r.stdout):equals(0)
	t:expect(r.stdout):contains("29 passed, 0 failed")
end)
