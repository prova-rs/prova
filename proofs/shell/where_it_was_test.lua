--- A killed conduct says where it was (docs/design/verifiers.md#a-kill-says-where-it-was): when a
--- bound fires, before the kill, prova reads each process of the conduct's tree (its `ps` state and
--- wait channel, and its stack: macOS `sample`, Linux `/proc/<pid>/stack`) and puts it in the error
--- after the tails. A hang that never reproduces otherwise leaves only "timed out".
---
--- Every case drives the SUBJECT through `prova.bin eval`: called directly in this file, `shell.run`
--- would exercise whichever prova is CONDUCTING the suite. The conduct that hangs is a prova too
--- (`prova.bin eval` again), so the tree read is the subject's own: a prova, its `sleep` and its reaper.

local function subject_eval(code)
  return shell.run({ prova.bin, "eval", code }, { merge_stderr = true, timeout = "60s" })
end

-- Read in a test body: `shell.run` is runtime-only, never at a file's collect time.
local function on_macos() return shell.run("uname -s").stdout:match("Darwin") ~= nil end

-- The subject runs a prova that never answers (it sleeps under its own shell.run) under a 2 s wall
-- bound, and prints the error that bound raised.
local function hung_under(bound)
  return subject_eval(string.format([[
local ok, err = pcall(function()
  return shell.run({ %q, "eval", "shell.run('sleep 60')" }, { %s })
end)
print("killed=" .. tostring(not ok))
print(tostring(err))
]], prova.bin, bound))
end

prova.test("a conduct killed at its wall bound says each process's state and stack", {
  covers = "docs/design/verifiers.md#a-kill-says-where-it-was",
  proves = "the stall that matters is the one nobody can reproduce: nextest's 'running for over 60 seconds' and a bare 'timed out' leave nothing to read, while the stack read before the kill names the frame it waited in",
}, function(t)
  local r = hung_under('timeout = "2s"')
  t:expect(r.stdout, "the hung conduct is killed"):contains("killed=true")
  t:expect(r.stdout, "the wall bound answered"):contains("timed out after")
  t:expect(r.stdout, "the error has the section"):contains("--- where it was, before the kill ---")
  t:expect(r.stdout, "each process has its state and wait channel"):matches("pid %d+ state %S+ wchan %S+: ")
  if on_macos() then
    -- The stack is sample's, held to the look's own 5s: on a loaded host it can pass it, and then
    -- the stack says so while the state line above stays (the sweep that found it: 1 in 1377 rows).
    if r.stdout:find("stack unread: the look passed its own 5s bound", 1, true) then
      t:log("loaded host: sample passed the look's 5s bound, so the state line is judged instead of the stack")
      t:expect(r.stdout, "a stack past the bound costs only the stack"):matches("pid %d+ state [^%s]+ wchan ")
    else
      t:expect(r.stdout, "the hung prova's stack, from sample"):contains("Call graph:")
      t:expect(r.stdout, "…with its innermost frames"):contains("Top of stack:")
    end
  end
end)

prova.test("a conduct killed at its idle and first-byte bounds says where it was too", {
  covers = "docs/design/verifiers.md#a-kill-says-where-it-was",
  proves = "every bound's kill is a hang's last chance to be read, and a mute tool wedged on a daemon is the case that needs its stack most",
}, function(t)
  local idle = hung_under('idle_timeout = "1s"')
  t:expect(idle.stdout, "the idle bound answered"):contains("idle_timeout")
  t:expect(idle.stdout, "…and said where it was"):contains("--- where it was, before the kill ---")
  local mute = hung_under('first_byte = "1s"')
  t:expect(mute.stdout, "the first-byte bound answered"):contains("never started")
  t:expect(mute.stdout, "…and said where it was"):contains("--- where it was, before the kill ---")
end)
