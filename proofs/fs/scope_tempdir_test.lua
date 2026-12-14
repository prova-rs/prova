--- `ctx:tempdir(name?)` addresses a directory; it never manufactures one
--- (docs/design/agent-ergonomics.md#context-tempdir-not-idempotent).
---
--- The verb reads as an accessor — it addresses the scope, the way `ctx:use`, `ctx:defer` and
--- `ctx:log` do — and it used to be a FACTORY, handing back a fresh empty directory per call. So
--- `fs.write(t:tempdir() .. "/cookies.txt", …)` followed by `fs.read(t:tempdir() ..
--- "/cookies.txt")` wrote one directory and read another. Nothing errored: reading a missing path
--- in a fresh directory simply yields nothing, and the proof failed much later on whatever
--- consumed the result. In the case that surfaced it that was a curl cookie jar, so a login flow
--- appeared to be rejected by the identity provider when the session cookie had merely been
--- written somewhere the next step never looked. About an hour, chasing an auth bug that did not
--- exist.
---
--- The name carries the "I need several" case the old factory was really being used for — without
--- giving up idempotence, because a name is answered consistently forever. That matters more than
--- it sounds: fifteen call sites in this repo had hand-rolled a counter and a subdirectory to get
--- distinct roots, which is the shape of a missing primitive.
---
--- Every case runs in a SANDBOX PACKAGE driven by `prova.bin`. `ctx:tempdir` is runtime behavior,
--- and runtime behavior asserted in a proof body would exercise whichever prova is CONDUCTING this
--- suite — usually an installed one — which is how a proof goes green on the very commit that
--- breaks the feature (CLAUDE.md, "the subtler form of the same trap").

local scaffold = require("scaffold")

--- Run one sandbox proof through the subject and hand back its result.
local function ran(t, proof)
  local proj = scaffold.package(t, { name = "sandbox", proofs = { ["sandbox_test.lua"] = proof } })
  return shell.run(prova.bin, { cwd = proj, merge_stderr = true, timeout = "60s" })
end

prova.test("asking twice, by the same name or by none, is asking for the same directory", {
  covers = "docs/design/agent-ergonomics.md#context-tempdir-not-idempotent",
  proves = "idempotence is the whole contract, and it has to hold at BOTH arities — a named directory that drifted would be the original defect wearing a parameter",
}, function(t)
  local r = ran(t, [[
prova.test("two asks, one directory", function(t)
  t:expect(t:tempdir(), "the unnamed one is stable"):equals(t:tempdir())
  t:expect(t:tempdir("plugin"), "…and so is a named one"):equals(t:tempdir("plugin"))
end)
]])
  t:expect(r.code, "the subject holds the contract: " .. r.stdout):equals(0)
end)

prova.test("what one call writes, another call reads", {
  covers = "docs/design/agent-ergonomics.md#context-tempdir-not-idempotent",
  proves = "the failure was never 'two paths differ' — it was a read that silently found nothing, so the assertion has to go through the FILESYSTEM the way the field case did, not merely compare strings",
}, function(t)
  local r = ran(t, [[
prova.test("a cookie jar written in setup is there at the read", function(t)
  fs.write(t:tempdir() .. "/cookies.txt", "session=abc123")
  -- Deliberately a fresh call, exactly as an author writing setup and assertion apart would.
  t:expect(fs.read(t:tempdir() .. "/cookies.txt"), "the second call reads what the first wrote")
    :equals("session=abc123")
end)
]])
  t:expect(r.code, "the subject holds the contract: " .. r.stdout):equals(0)
end)

prova.test("different names are different directories, and they do not leak into each other", {
  covers = "docs/design/agent-ergonomics.md#context-tempdir-not-idempotent",
  proves = "this is the case the old factory served and a bare memo would have removed: a proof that stands up a plugin AND its consumer needs two roots, and needs each to contain only what it was given — distinct PATHS alone would not be enough if the trees overlapped",
}, function(t)
  local r = ran(t, [[
prova.test("a plugin and its consumer", function(t)
  local plugin, consumer = t:tempdir("plugin"), t:tempdir("consumer")
  t:expect(plugin, "two names, two directories"):never():equals(consumer)
  t:expect(plugin, "…and neither is the unnamed one"):never():equals(t:tempdir())

  fs.write(plugin .. "/prova.toml", "# the plugin\n")
  t:expect(fs.exists(consumer .. "/prova.toml"), "the consumer sees none of the plugin's files")
    :is_false()
end)
]])
  t:expect(r.code, "the subject holds the contract: " .. r.stdout):equals(0)
end)

prova.test("the name reaches the directory's own path, so a failed run is readable on disk", {
  covers = "docs/design/agent-ergonomics.md#context-tempdir-not-idempotent",
  proves = "the hour this cost was spent asking WHICH directory the run had actually written to; three sandboxes under indistinguishable hex names leave that question to be re-derived from the proof, and a name in the path answers it with `ls`",
}, function(t)
  local r = ran(t, [[
prova.test("named on disk", function(t)
  print("PLUGIN=" .. t:tempdir("plugin"))
  -- A name that is not path-safe must not escape the temp root — it is sanitized, not honored.
  print("HOSTILE=" .. t:tempdir("../escape hatch"))
end)
]])
  t:expect(r.code, "the subject ran: " .. r.stdout):equals(0)
  local plugin = r.stdout:match("PLUGIN=(%S+)")
  t:expect(plugin, "the name is in the path: " .. tostring(plugin)):contains("plugin")

  local hostile = r.stdout:match("HOSTILE=(%S+)")
  t:expect(hostile, "a traversal is not honored"):never():contains("..")
  t:expect(hostile, "…nor a separator that would nest it elsewhere"):never():contains("escape/")
  -- The root's SPELLING moved when scope directories were gathered under one per-run root
  -- (agent-ergonomics.md#scope-tempdirs-outlive-a-run-that-never-tears-down): it was
  -- `<tmp>/prova-<pid>-…`, it is now `<base>/prova/run-<pid>/…`. Asserting the new shape is
  -- strictly tighter than the old `prova-` substring — it pins the path inside THIS run's root,
  -- which is what "did not escape" actually means now that a root exists to escape from.
  t:expect(hostile, "…and it still lands under this run's own root"):contains("/prova/run-")
end)

prova.test("the sandbox builder asks for a distinct directory every time", {
  covers = "docs/design/agent-ergonomics.md#context-tempdir-not-idempotent",
  proves = "`scaffold.package` is where fifteen call sites' worth of this need was consolidated, so the key it passes is worth pinning: sharing a root does not fail loudly, it overwrites, and the proof then asserts against a package it never built",
}, function(t)
  -- A STUB context, deliberately. What belongs to scaffold is which KEY it asks for — the
  -- directory that key resolves to belongs to the runtime, and is proven above through
  -- `prova.bin`. Asserting the resolved path here instead would read the CONDUCTING binary's
  -- `tempdir` and go red on an older one for reasons that say nothing about this helper.
  local asked = {}
  local probe = t:tempdir("scaffold-probe")
  local fake = {
    tempdir = function(_, key)
      asked[#asked + 1] = key
      local dir = probe .. "/" .. #asked
      fs.mkdir(dir)
      return dir
    end,
  }

  scaffold.package(fake, { name = "alpha", proofs = { ["a_test.lua"] = 'prova.test("a", function(t) end)\n' } })
  t:expect(asked[1], "a caller's name is what the directory is asked for by"):equals("alpha")

  -- Unnamed callers must still get distinct roots — the old one-sandbox call shape is everywhere,
  -- and it must not silently collide now that the key decides identity.
  scaffold.package(fake, {})
  scaffold.package(fake, {})
  t:expect(asked[2], "two unnamed packages ask for two directories"):never():equals(asked[3])
end)

prova.test("the memo is per scope instance, so a fixture and its test do not share", {
  covers = "docs/design/agent-ergonomics.md#context-tempdir-not-idempotent",
  proves = "a per-RUN memo would read identically in the happy case while quietly letting one test see another's scratch files — this is the assertion that separates the fix from a worse bug wearing its clothes",
}, function(t)
  local r = ran(t, [[
local workspace = prova.fixture("workspace", Scope.File, function(ctx)
  fs.write(ctx:tempdir() .. "/marker", "from the fixture")
  return { dir = ctx:tempdir() }
end)

prova.test("a fixture's tempdir is its own scope's", function(t)
  local ws = t:use(workspace)
  t:expect(fs.read(ws.dir .. "/marker"), "the fixture saw one directory throughout")
    :equals("from the fixture")
  t:expect(t:tempdir(), "the test's own scratch is a different scope's"):never():equals(ws.dir)
end)
]])
  t:expect(r.code, "the subject holds the contract: " .. r.stdout):equals(0)
end)

-- ── reaping (agent-ergonomics.md#scope-tempdirs-outlive-a-run-that-never-tears-down) ────────────

prova.test("a run that is KILLED leaves one identifiable root, and the next run reaps it", {
  covers = "docs/design/agent-ergonomics.md#scope-tempdirs-outlive-a-run-that-never-tears-down",
  proves = "'all are removed when the scope ends' held only for runs that reach the end — 6,683 orphaned directories from 1,543 dead pids, measured 2026-09-14, and 10,855 by the time this was written. A kill is not an edge case: it is Ctrl-C, a CI cancel, an agent's timeout. The fix is only real if a DEAD owner's scratch goes away without that owner's cooperation",
}, function(t)
  local base = t:tempdir("reap-base")
  local pkg = t:tempdir("reap-pkg")
  fs.mkdir(pkg .. "/proofs")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  -- A proof that makes a scope directory and then hangs, so the run can only end by being killed.
  fs.write(pkg .. "/proofs/wedge_test.lua", [[
prova.test("makes scratch then waits to be killed", function(t)
  print("SCRATCH=" .. t:tempdir("victim"))
  prova.sleep(120000)
end)
]])

  -- PROVA_SCRATCH_DIR isolates this from the developer's real base: the sweep removes things, and
  -- a proof that reaps outside its own sandbox is a proof that can ruin someone's afternoon.
  local env = { PROVA_SCRATCH_DIR = base }
  local victim = shell.spawn({ prova.bin }, { cwd = pkg, env = env })
  local scratch
  for _ = 1, 600 do
    scratch = (victim:output() or ""):match("SCRATCH=(%S+)")
    if scratch then break end
    prova.sleep(50)
  end
  t:expect(scratch, "the victim made a scope directory: " .. tostring(victim:output())):is_truthy()
  t:expect(fs.exists(scratch), "…which exists while it runs"):is_true()

  -- Kill it outright — no teardown, which is the whole point.
  victim:stop()
  t:expect(fs.exists(scratch), "the kill leaves the scratch behind (the defect this fixes)"):is_true()

  -- A LATER prova, with no knowledge of the victim, sweeps the dead owner's root.
  local later = shell.run({ prova.bin, "eval", 'print("swept")' },
    { cwd = pkg, env = env, merge_stderr = true, timeout = "60s" })
  t:expect(later.code, "the later run succeeds: " .. later.stdout):equals(0)
  t:expect(fs.exists(scratch), "…and the dead run's scratch is gone"):is_false()
end)

prova.test("everything a run writes to the temp directory is under its own root, so nothing is left for good", {
  requires = { "unix" },
  covers = "docs/design/agent-ergonomics.md#scope-tempdirs-outlive-a-run-that-never-tears-down",
  proves = "the sweep only reaches the run's own root, and five writers never used it: a render with no destination, the stdio, terminal and shell shims, and the capacity notes. 21,317 render directories in ten days on one host, with nothing that would ever take them (ergon:E/prova-bytes-under-job-root)",
}, function(t)
  -- A short temp root: the mock's socket lives in it, and macOS caps a socket path at 104 bytes.
  local tmp = shell.run({ "mktemp", "-d", "/tmp/prova.XXXXXX" }, { check = true }).stdout:match("%S+")
  t:defer(function() fs.remove_all(tmp) end)
  local pkg = t:tempdir("pkg")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/arch/archetype.yaml", '---\ndescription: "a probe"\nrequires:\n  archetect: "3.0.0"\n')
  fs.write(pkg .. "/arch/archetype.lua", 'directory.render("contents", Context.new())\n')
  fs.write(pkg .. "/arch/contents/marker.txt", "rendered\n")
  -- A `cargo` that writes one note where the run told it to, as a row that never got its slot does.
  fs.write(pkg .. "/bin/cargo", '#!/bin/sh\nprintf "exe\\ttest\\twhy\\n" > "$PROVA_INFRA_FILE"\necho "NOTES=$PROVA_INFRA_FILE"\n')
  shell.run({ "chmod", "+x", pkg .. "/bin/cargo" }, { check = true })
  fs.write(pkg .. "/proofs/writers_test.lua", [[
prova.test("each writer once", function(t)
  local out = archetect.render({ source = prova.root .. "/arch", defaults = true })
  print("RENDER=" .. out.path)
  t:expect(fs.exists(out.path .. "/marker.txt"), "rendered"):is_true()
  stdio.mock(t, { as = "one", framing = "line", codec = "json" })
  stdio.proxy(t, { as = "two", upstream = { "/bin/cat" }, framing = "line" })
  terminal.mock(t, { as = "three" })
  terminal.proxy(t, { as = "four", upstream = "/bin/echo" })
  local first, second = shell.proxy(t, { as = "five", upstream = "/bin/echo" }), shell.proxy(t, { as = "five" })
  t:expect(first.env.PATH, "two proxies of one name each have their own directory"):never():equals(second.env.PATH)
  local notes = shell.run({ "cargo", "nextest", "run" }, { env = { PATH = prova.root .. "/bin:/usr/bin:/bin" } })
  print(notes.stdout)
end)
]])
  -- PROVA_SCRATCH_DIR unset: the run's root is under the $TMPDIR it was given, as on a real host.
  local env = { TMPDIR = tmp .. "/", PROVA_SCRATCH_DIR = "", PROVA_GATE_TMPDIR = "" }
  local r = shell.run({ prova.bin }, { cwd = pkg, env = env, merge_stderr = true, timeout = "60s" })
  t:expect(r.code, "the subject ran each writer: " .. r.stdout):equals(0)
  t:expect(r.stdout:match("RENDER=(%S+)"), "the render says where it is"):contains("/prova/run-")
  t:expect(r.stdout:match("NOTES=(%S+)"), "the notes were handed over"):contains("/prova/run-")
  t:expect(table.concat(fs.glob(tmp, "*"), " "), "the temp directory holds the one root"):equals(tmp .. "/prova")

  local later = shell.run({ prova.bin, "eval", 'print("swept")' },
    { cwd = pkg, env = env, merge_stderr = true, timeout = "60s" })
  t:expect(later.code, later.stdout):equals(0)
  t:expect(fs.glob(tmp, "prova/run-*"), "and the next run leaves nothing of the last"):is_empty()
end)

prova.test("a LIVE run's scratch is never reaped by another run", {
  covers = "docs/design/agent-ergonomics.md#scope-tempdirs-outlive-a-run-that-never-tears-down",
  proves = "the negative control, and the only way this change could be worse than the leak it replaces: a sweep that cannot tell live from dead deletes the scratch of a run that is still using it — a data race with someone else's test, caused by housekeeping",
}, function(t)
  local base = t:tempdir("live-base")
  local pkg = t:tempdir("live-pkg")
  fs.mkdir(pkg .. "/proofs")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/proofs/holder_test.lua", [[
prova.test("holds its scratch open", function(t)
  print("SCRATCH=" .. t:tempdir("alive"))
  prova.sleep(8000)
end)
]])
  local env = { PROVA_SCRATCH_DIR = base }
  local live = t:manage(shell.spawn({ prova.bin }, { cwd = pkg, env = env }))
  local scratch
  for _ = 1, 600 do
    scratch = (live:output() or ""):match("SCRATCH=(%S+)")
    if scratch then break end
    prova.sleep(50)
  end
  t:expect(scratch, "the live run made its scratch"):is_truthy()

  -- A second run sweeps while the first is still going.
  local other = shell.run({ prova.bin, "eval", 'print("sweeping")' },
    { cwd = pkg, env = env, merge_stderr = true, timeout = "60s" })
  t:expect(other.code, other.stdout):equals(0)
  t:expect(fs.exists(scratch), "the LIVE run's scratch survived the sweep"):is_true()
end)

prova.test("two fixtures of one scope each get a tempdir of their own", {
  covers = "docs/design/agent-ergonomics.md#context-tempdir-not-idempotent",
  proves = "a fixture's ctx:tempdir() is the fixture's, not merely its scope's: two Scope.File fixtures in one proof file each asking for the unnamed tempdir once shared one directory, so the second render found the first's files (D, 2026-11-09, two archetype renders in one file). Within a fixture the accessor stays idempotent",
}, function(t)
  local r = ran(t, [[
local one = prova.fixture("one", Scope.File, function(ctx)
  local dir = ctx:tempdir()
  t_one_again = ctx:tempdir()
  fs.write(dir .. "/marker", "one")
  return { dir = dir, named = ctx:tempdir("x") }
end)
local two = prova.fixture("two", Scope.File, function(ctx)
  local dir = ctx:tempdir()
  t_two_found = fs.exists(dir .. "/marker")
  return { dir = dir, named = ctx:tempdir("x") }
end)
prova.test("each fixture's tempdir is its own", function(t)
  local a, b = t:use(one), t:use(two)
  t:expect(a.dir, "two fixtures, two directories"):never():equals(b.dir)
  t:expect(a.named, "a named one is the fixture's too"):never():equals(b.named)
  t:expect(t_one_again, "within a fixture the accessor is idempotent"):equals(a.dir)
  t:expect(t_two_found, "the second fixture sees nothing the first wrote"):equals(false)
  t:expect(t:tempdir(), "and the test's own is neither"):never():equals(a.dir)
end)
]])
  t:expect(r.code, "the subject holds the contract: " .. r.stdout):equals(0)
end)

--- The socket's room is counted on the real path, and a run whose temp directory is too long says where it went.
for _, case in ipairs({
  { case = "the run's own root, when the socket fits there", deep = 0, under = "/prova/run-", says = false },
  { case = "a root in /tmp, said once, when it doesn't", deep = 70, under = "/tmp/prova-", says = true },
}) do
  prova.test("a tempdir asked for a socket has room for it: " .. case.case, {
    requires = { "unix" },
    covers = "docs/design/agent-ergonomics.md#a-short-tempdir-holds-a-socket",
    proves = "a proof that boots a daemon never makes its own directory in /tmp by name, which left the run's volume and outlived a killed run",
  }, function(t)
    -- Made by hand: the prova conducting this file may not have the option its subject is judged on.
    local tmp = shell.run({ "mktemp", "-d", "/tmp/prova.XXXXXX" }, { check = true }).stdout:match("%S+")
    t:defer(function() fs.remove_all(tmp) end)
    local deep = tmp .. (case.deep > 0 and "/" .. string.rep("d", case.deep) or "")
    fs.mkdir(deep)
    local pkg = t:tempdir("pkg")
    fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
    fs.write(pkg .. "/proofs/short_test.lua", [[
prova.test("asks", function(t)
  local dir = t:tempdir("node", { socket = "run/app.sock" })
  print("DIR=" .. dir)
  fs.mkdir(dir .. "/run")
  local real = shell.run({ "/bin/pwd", "-P" }, { cwd = dir, check = true }).stdout:match("%S+")
  t:expect(#real + 1 + #"run/app.sock", "the socket's real path"):lte(103)
  t:expect(t:tempdir("node", { socket = "run/app.sock" }), "the same one again"):equals(dir)
  t:expect(t:tempdir("node"), "and by its name alone"):equals(dir)
  local ok, why = pcall(function() return t:tempdir("node", { socket = string.rep("s", 100) }) end)
  t:expect(ok, "no room for a longer one"):is_false()
  t:expect(tostring(why), "says what to do"):contains("where it is first asked for")
  for _, bad in ipairs({ { socket = "/abs.sock" }, { socket = "../up.sock" }, { sockets = "a" }, { socket = 7 } }) do
    t:expect(pcall(function() return t:tempdir("bad", bad) end), "refused"):is_false()
  end
  ok, why = pcall(function() return t:tempdir("long", { socket = string.rep("s", 103) }) end)
  t:expect(ok, "a socket that fits nowhere"):is_false()
  t:expect(tostring(why)):contains("under /tmp, over the 103")
end)
]])
    local r = shell.run({ prova.bin }, { cwd = pkg, merge_stderr = true, timeout = "60s",
      env = { TMPDIR = deep .. "/", PROVA_SCRATCH_DIR = "", PROVA_GATE_TMPDIR = "" } })
    t:expect(r.code, "the subject: " .. r.stdout):equals(0)
    local dir = r.stdout:match("DIR=(%S+)")
    t:expect(dir, "where it is"):contains(case.under)
    local _, told = r.stdout:gsub("so this one is " .. dir:gsub("%p", "%%%0"), "")
    t:expect(told > 0, "said, with the length: " .. r.stdout):equals(case.says)
    t:expect(fs.exists(dir), "removed with its scope"):is_false()
  end)
end
