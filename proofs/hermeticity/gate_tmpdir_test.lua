-- A gate's scratch lives where its host says, never on the live log's drive by default (ergon:E/gate-tmpdir-on-aiml,
-- D's ruling m/55563). A host names a root in PROVA_GATE_TMPDIR (Herald's `[env]`). Prova gives each run its own
-- short dir inside it as TMPDIR, probes it with a deadline before anything runs, refuses by name when it doesn't
-- answer, and never falls back silently to /var/folders.

local function eval_with(root, code)
  return shell.run({ prova.bin, "eval", code },
    { env = { PROVA_GATE_TMPDIR = root }, timeout = "60s" })
end

prova.test("a gate's TMPDIR is its own dir inside the host's named root", {
  proves = "with PROVA_GATE_TMPDIR set, every child a run starts reads a TMPDIR inside that root, so a hermetic swarm's flushes land on the volume the host named (AIML), never the internal drive's /var/folders",
}, function(t)
  local root = t:tempdir("gate-tmp")
  local r = eval_with(root, 'return shell.run("printf %s \\"$TMPDIR\\"").stdout')
  t:expect(r.code, r.stderr):equals(0)
  t:expect(r.stdout:sub(1, #root), "TMPDIR sits inside the named root:\n" .. r.stdout):equals(root)
end)

prova.test("a run probes the root once: its children take its TMPDIR and never the root again", {
  proves = "a child of a gated run, a nested prova above all, is handed TMPDIR inside the root and no PROVA_GATE_TMPDIR, so one stall of the host's volume can't end every nested run in a proof as tmpdir infra",
}, function(t)
  local root = t:tempdir("gate-tmp-once")
  local r = eval_with(root,
    'return shell.run("printf %s/%s \\"${PROVA_GATE_TMPDIR-unset}\\" \\"$TMPDIR\\"").stdout')
  t:expect(r.code, r.stderr):equals(0)
  t:expect(r.stdout:sub(1, 6), "the child is handed no root to probe:\n" .. r.stdout):equals("unset/")
  t:expect(r.stdout:sub(7, 6 + #root), "and its TMPDIR inside the root:\n" .. r.stdout):equals(root)
end)

prova.test("a run's gate dir is removed when the run ends", {
  proves = "the per-run dir is the run's own and goes with it, so a host's root never fills with every gate's leavings",
}, function(t)
  local root = t:tempdir("gate-tmp-gone")
  local r = eval_with(root, 'return shell.run("printf %s \\"$TMPDIR\\"").stdout')
  t:expect(r.code, r.stderr):equals(0)
  t:expect(fs.exists(r.stdout:gsub("%s+$", "")), "the run's dir is gone: " .. r.stdout):is_false()
end)

prova.test("a named root that isn't there refuses the run by name, before anything runs", {
  proves = "an unmounted AIML is never written through to the internal drive: the run ends as host infra (exit 2), naming PROVA_GATE_TMPDIR, the path, and the fix",
}, function(t)
  local root = t:tempdir("gate-tmp-absent") .. "/not-mounted"
  local r = eval_with(root, 'return "ran"')
  t:expect(r.code, r.stdout .. r.stderr):equals(2)
  t:expect(r.stderr, "names the variable"):contains("PROVA_GATE_TMPDIR")
  t:expect(r.stderr, "names the path"):contains(root)
  t:expect(r.stdout:find("ran", 1, true), "nothing ran: " .. r.stdout):is_nil()
  t:expect(fs.exists(root), "nothing was created in its place"):is_false()
end)

prova.test("a dead run's dir is reaped, and nothing else in the root is", {
  proves = "a killed gate's dir goes with the next run on its root, by its pid being gone, while a dir prova didn't name ('cafe', a hash that parses as hex) is never read as a dead run's (L's should reap-root-is-host-local-and-prova's)",
}, function(t)
  local root = t:tempdir("gate-tmp-reap")
  -- 7ffffffe is no live pid: a run that was killed there.
  fs.mkdir(root .. "/prova-7ffffffe")
  fs.mkdir(root .. "/cafe")
  local r = eval_with(root, 'return "ran"')
  t:expect(r.code, r.stderr):equals(0)
  t:expect(fs.exists(root .. "/prova-7ffffffe"), "the dead run's dir is reaped"):is_false()
  t:expect(fs.exists(root .. "/cafe"), "a name prova didn't give is left"):is_true()
end)
