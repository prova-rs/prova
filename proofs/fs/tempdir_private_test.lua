--- Prova's temp directories are private: `t:tempdir`, a fixture's `ctx:tempdir`, one made with room
--- for a socket, and `fs.tempdir` are each created 0700, so a secret a proof stages there (an
--- instance's user-data, a key) is never readable by another user on a shared /tmp, whether or not
--- the package remembers to chmod.
---
--- Runtime behaviour, so it runs in a sandbox package driven by `prova.bin`: a body here would judge
--- whichever prova is conducting this suite.

local CHILD = [[
local function mode(dir)
  local r = shell.run({ "ls", "-ld", dir })
  return r.stdout:sub(1, 10)
end

local held = prova.fixture("held", Scope.File, function(ctx)
  return ctx:tempdir()
end)

prova.test("t:tempdir", {}, function(t)
  t:expect(mode(t:tempdir())):equals("drwx------")
end)

prova.test("a named t:tempdir", {}, function(t)
  t:expect(mode(t:tempdir("named"))):equals("drwx------")
end)

prova.test("a fixture's ctx:tempdir", {}, function(t)
  t:expect(mode(t:use(held))):equals("drwx------")
end)

prova.test("a tempdir with room for a socket", {}, function(t)
  t:expect(mode(t:tempdir("sock", { socket = "s.sock" }))):equals("drwx------")
end)

prova.test("fs.tempdir", {}, function(t)
  t:expect(mode(fs.tempdir())):equals("drwx------")
end)
]]

prova.test("every temp directory prova makes is 0700", {
  proves = "a package gets private scratch by default: no other user can enter a directory prova made",
  requires = { "unix" },
}, function(t)
  local dir = t:tempdir("private")
  fs.mkdir(dir .. "/proofs")
  fs.write(dir .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(dir .. "/proofs/modes_test.lua", CHILD)
  local r = shell.run({ prova.bin }, { cwd = dir, merge_stderr = true, check = false })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("5 passed, 0 failed")
end)

prova.test("a narrow umask still gets a writable 0700 directory", {
  proves = "the mode is exact: a umask that would strip the owner's write leaves prova's scratch usable",
  requires = { "unix" },
}, function(t)
  local dir = t:tempdir("umask")
  fs.mkdir(dir .. "/proofs")
  fs.write(dir .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(dir .. "/proofs/umask_test.lua", [[
prova.test("narrow", {}, function(t)
  local d = t:tempdir()
  t:expect(shell.run({ "ls", "-ld", d }).stdout:sub(1, 10)):equals("drwx------")
  fs.write(d .. "/f", "x")
  t:expect(fs.read(d .. "/f")):equals("x")
end)
]])
  local r = shell.run({ "sh", "-c", "umask 0277 && exec \"$0\"", prova.bin }, { cwd = dir, merge_stderr = true, check = false })
  t:expect(r.code, r.stdout):equals(0)
  -- A host that names a gate root makes the run's dir there too, under the same umask.
  local gate = t:tempdir("gate")
  local g = shell.run({ "sh", "-c", "umask 0277 && exec \"$0\"", prova.bin },
    { cwd = dir, merge_stderr = true, check = false, env = { PROVA_GATE_TMPDIR = gate } })
  t:expect(g.code, "under a gate root:\n" .. g.stdout):equals(0)
end)
