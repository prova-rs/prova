--- An ended process's output is whole: its last line is never lost between its exit and the read that follows.
---
--- The exit and the last output arrive together. `os.execute` blocks prova's one thread until both are waiting, so the
--- order they are taken in is the product's, never the scheduler's: before, the exit always came first.
---
--- The subject is `prova.bin`: called directly here, the drivers would be the conducting binary's.

local function said(script)
  return shell.run({ prova.bin, "eval", script }, { merge_stderr = true, timeout = "60s" }).stdout
end

for _, row in ipairs({
  { how = "wait", script = [[
    local proc = shell.spawn({ "sh", "-c", "echo its last words" })
    os.execute("sleep 0.3")
    proc:wait()
    io.write("read: " .. proc:output())
  ]] },
  { how = "stop", script = [[
    local proc = shell.spawn({ "sh", "-c", "echo its last words; sleep 60" })
    os.execute("sleep 0.3")
    proc:stop()
    io.write("read: " .. proc:output())
  ]] },
}) do
  prova.test("what a process said last is in its output after " .. row.how, {
    covers = "docs/design/verifiers.md#an-ended-process-has-said-everything",
    requires = { "sh" },
  }, function(t)
    t:expect(said(row.script)):contains("read: its last words")
  end)
end

prova.test("what a stdio session said last is in its stderr after wait", {
  covers = "docs/design/verifiers.md#an-ended-process-has-said-everything",
  requires = { "sh" },
}, function(t)
  local dir = t:tempdir() .. "/pkg"
  fs.mkdir(dir .. "/proofs")
  fs.write(dir .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(dir .. "/proofs/last_test.lua", [[
prova.test("last", function(t)
  local session = stdio.spawn(t, { cmd = { "sh", "-c", "echo its last words >&2" } })
  os.execute("sleep 0.3")
  session:wait()
  t:expect(session:stderr()):contains("its last words")
end)
]])
  local r = shell.run({ prova.bin }, { cwd = dir, merge_stderr = true, timeout = "60s" })
  t:expect(r.code, r.stdout):equals(0)
end)

prova.test("a descendant that keeps the pipe open can't hold wait", {
  covers = "docs/design/verifiers.md#an-ended-process-has-said-everything",
  requires = { "sh" },
}, function(t)
  local out = said([[
    local proc = shell.spawn({ "sh", "-c", "sleep 20 & echo its last words" })
    local began = os.time()
    proc:wait()
    io.write("read: " .. proc:output() .. "within " .. tostring(os.time() - began < 10))
    proc:stop()
  ]])
  t:expect(out):contains("read: its last words")
  t:expect(out, "long before the descendant ends"):contains("within true")
end)
