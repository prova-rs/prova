--- An agent asked to prove a step tends to assert that the step ran: it exited 0, a value is there,
--- a value has the right shape. Each of those passes on a system where the step did nothing. The
--- teaching names those shapes on their own page, `learn effect`, reached from where the agent reads how
--- to write and harden a proof, with what to
--- assert instead and how to see the proof fail (docs/design/agent-ergonomics.md#effect-not-exit).
---
--- It reads the shipped pages through `prova.bin`, the way the agent reads them.

local COVERS = "docs/design/agent-ergonomics.md#effect-not-exit"

local function learn(t, topic)
  local r = shell.run({ prova.bin, "learn", topic }, { merge_stderr = true, timeout = "30s" })
  t:expect(r.code, "learn " .. topic .. ": " .. r.stdout):equals(0)
  return r.stdout
end

--- A page's prose with its line wraps collapsed, so a re-wrap never reads as a change in what it says.
local function flat(text)
  return (text:gsub("%s+", " "))
end

prova.test("learn effect names each shallow proof, what it passes on, and what to assert instead", {
  covers = COVERS,
}, function(t)
  local s = learn(t, "effect")
  t:expect(s, "the page says what it is"):contains("# effect — assert what the step leaves behind, not that it ran")
  t:expect_all(function()
    -- Each shape, the broken system it passes on, and its fix, on one row.
    for _, row in ipairs({
      { "exited 0", "replaced by `exit 0`", "what it leaves behind" },
      { "present", "the wrong one", "compared with where it comes from" },
      { "shape", "a stale one", "source of truth" },
      { "names", "a config nothing reads", "the behaviour the config produces" },
    }) do
      local line = s:match("\n(|[^\n]*" .. row[1]:gsub("%p", "%%%0") .. "[^\n]*)")
      t:expect(line, "a row for asserting " .. row[1]):never():is_nil()
      if line then
        t:expect(line, row[1] .. ": what it passes on"):contains(row[2])
        t:expect(line, row[1] .. ": what to assert instead"):contains(row[3])
      end
    end
    t:expect(s, "the shallow example asserts an exit status"):contains('match("status=(%d+)")):equals("0")')
    t:expect(s, "and the effect example compares two sources"):contains(':equals(interface_address("wg0"))')
    t:expect(s, "seeing it fail: a falsifier that makes the step a no-op"):contains("`falsified_by` that stubs the step to a no-op")
    t:expect(s, "run under the falsify verb"):contains("`prova tests falsify`")
  end)
end)

prova.test("learn authoring and learn falsify say it where proofs are written and hardened, and point there", {
  covers = COVERS,
}, function(t)
  local page = flat(learn(t, "authoring"))
  local falsify = flat(learn(t, "falsify"))
  local shallow = learn(t, "shallow")
  local exit_code = learn(t, "exit-code")
  t:expect_all(function()
    t:expect(falsify, "falsify points to it"):contains("The usual shapes of a proof that passes on a broken system, and their fixes: `prova learn effect`.")
    t:expect(shallow, "an agent's own word reaches it"):contains("# effect — ")
    t:expect(exit_code, "and so does the other"):contains("# effect — ")
    t:expect(page, "the four shallow shapes"):contains("A step that exited 0, a value merely present or of the right shape, a config that only names it: all four pass on a broken system.")
    t:expect(page, "the fix"):contains("Assert what the step leaves behind, by value")
    t:expect(page, "the pointer"):contains("(`prova learn effect`)")
  end)
end)
