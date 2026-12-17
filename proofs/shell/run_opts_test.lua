--- shell.run options that let the portable ARGV form cover what previously forced a shell string:
---   merge_stderr — fold stderr into stdout (retires the `2>&1` redirect, ~35 sites).
---   stdin        — feed the program's input (retires `printf x | cmd`; even `A | B` becomes
---                  `shell.run(B, { stdin = shell.run(A).stdout })`).
--- The subject is prova.bin itself — cross-platform — so these run everywhere, not just under `sh`.

prova.test("merge_stderr folds stderr into stdout — no 2>&1 needed",
  { proves = "increment-2: shell.run { merge_stderr } captures stderr in stdout" }, function(t)
  local r = shell.run({ prova.bin, "eval", 'io.write("OUT\\n"); io.stderr:write("ERR\\n")' },
    { merge_stderr = true })
  t:expect(r.stdout):contains("OUT")
  t:expect(r.stdout):contains("ERR")            -- stderr folded into stdout
  t:expect(r.stderr):equals("")                  -- and no longer on the separate stream
end)

prova.test("stdin feeds the program's input — no pipe needed",
  { proves = "increment-2: shell.run { stdin } feeds stdin" }, function(t)
  local r = shell.run({ prova.bin, "eval", 'io.write(io.read("a") or "")' },
    { stdin = "hello-stdin" })
  t:expect(r.stdout):contains("hello-stdin")
end)

-- unset: a variable the child would inherit is gone, not empty. prova-git can't otherwise clear a GIT_DIR an
-- enclosing hook exported, since `env` can only set.
local probe = 'local _ = io.write(tostring(os.getenv("HOME")), "|", tostring(os.getenv("PROVA_VAR_DIR")))'

prova.test("unset removes an inherited variable from shell.run's child, and one prova sets itself",
  { proves = "shell.run { unset } removes a variable rather than setting it empty" }, function(t)
  t:expect(os.getenv("HOME"), "the row needs HOME inherited"):is_truthy()
  local before = shell.run({ prova.bin, "eval", probe }).stdout
  t:expect(before, "inherited, and prova's own empty PROVA_VAR_DIR"):matches("^[^|]+|$")
  local r = shell.run({ prova.bin, "eval", probe }, { unset = { "HOME", "PROVA_VAR_DIR" } })
  t:expect(r.stdout):equals("nil|nil")
end)

prova.test("unset removes an inherited variable from shell.spawn's child",
  { proves = "shell.spawn { unset } removes a variable too" }, function(t)
  local out = t:tempdir() .. "/out"
  local p = shell.spawn({ prova.bin, "eval", 'local f = io.open(' .. string.format("%q", out)
    .. ', "w"); f:write(tostring(os.getenv("HOME"))); f:close()' }, { unset = { "HOME" } })
  p:wait()
  t:expect(fs.read(out)):equals("nil")
end)

prova.test("unset refuses a name env also sets, and anything but a list of names",
  { proves = "shell.run { unset } says what it can't mean, by name" }, function(t)
  local ok, err = pcall(shell.run, { prova.bin, "eval", "" }, { env = { GIT_DIR = "x" }, unset = { "GIT_DIR" } })
  t:expect(ok):is_false()
  t:expect(tostring(err)):contains("GIT_DIR is both set in env and named in unset")
  ok, err = pcall(shell.run, { prova.bin, "eval", "" }, { unset = "GIT_DIR" })
  t:expect(ok):is_false()
  t:expect(tostring(err)):contains("unset must be a list of variable names")
  ok, err = pcall(shell.spawn, { prova.bin, "eval", "" }, { unset = { "A=B" } })
  t:expect(ok):is_false()
  t:expect(tostring(err)):contains('"A=B" is not a variable name')
end)
