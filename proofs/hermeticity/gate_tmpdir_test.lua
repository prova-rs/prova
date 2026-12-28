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

-- A host's own file names the root for every run its env names none for: a session's hand run and `prova mcp` settled
-- in /var/folders, where the same churn cost fseventsd 6.5 times the CPU of AIML (MB14M3, 2026-12-28).
local function eval_by_file(t, text, code, env)
  local config = t:tempdir("host-config")
  fs.write(config .. "/prova/host.toml", text)
  local all = { XDG_CONFIG_HOME = config, PROVA_GATE_TMPDIR = "", PROVA_GATE_TMPDIR_SETTLED = "" }
  for k, v in pairs(env or {}) do
    all[k] = v
  end
  return shell.run({ prova.bin, "eval", code }, { env = all, timeout = "60s" })
end

local TMPDIR_AND_SETTLED = 'return shell.run("printf %s/%s \\"$TMPDIR\\" \\"${PROVA_GATE_TMPDIR_SETTLED-unset}\\"").stdout'

prova.test("a host's file names the root for a run whose env names none", {
  proves = "scratch_root in the host's ~/.config/prova/host.toml settles every run's TMPDIR in that root, as PROVA_GATE_TMPDIR does, so a hand run and prova mcp keep their churn off the internal drive too",
}, function(t)
  local root = t:tempdir("host-root")
  local r = eval_by_file(t, 'scratch_root = "' .. root .. '"\n', TMPDIR_AND_SETTLED)
  t:expect(r.code, r.stderr):equals(0)
  t:expect(r.stdout:sub(1, #root), "TMPDIR sits inside the file's root:\n" .. r.stdout):equals(root)
  t:expect(r.stdout:find("unset", 1, true), "a child is handed the dir it settled, so it reads no file:\n" .. r.stdout):is_nil()
end)

prova.test("the env's root wins over the host's file, and a settled run's child reads no file", {
  proves = "PROVA_GATE_TMPDIR still names a gate's root where the host file names another, and a child handed PROVA_GATE_TMPDIR_SETTLED never probes the file's root again",
}, function(t)
  local from_env, from_file = t:tempdir("env-root"), t:tempdir("file-root")
  local r = eval_by_file(t, 'scratch_root = "' .. from_file .. '"\n', TMPDIR_AND_SETTLED, { PROVA_GATE_TMPDIR = from_env })
  t:expect(r.code, r.stderr):equals(0)
  t:expect(r.stdout:sub(1, #from_env), "the env's root:\n" .. r.stdout):equals(from_env)
  local settled = eval_by_file(t, 'scratch_root = "' .. from_file .. '"\n', 'return shell.run("printf %s \\"$TMPDIR\\"").stdout',
    { PROVA_GATE_TMPDIR_SETTLED = from_env, TMPDIR = from_env .. "/" })
  t:expect(settled.code, settled.stderr):equals(0)
  t:expect(settled.stdout:sub(1, #from_env), "the TMPDIR it was handed:\n" .. settled.stdout):equals(from_env)
end)

prova.test("a host file this build can't read refuses the run by name, and a key it doesn't know is only said", {
  proves = "a newer schema in host.toml ends the run as host infra (exit 2), naming the file and the schema, and an unknown key is a WARN on stderr while the run goes on (rule 8)",
}, function(t)
  local root = t:tempdir("host-root-schema")
  local newer = eval_by_file(t, 'schema = 2\nscratch_root = "' .. root .. '"\n', 'return "ran"')
  t:expect(newer.code, newer.stdout .. newer.stderr):equals(2)
  t:expect(newer.stderr, "names the file"):contains("host.toml")
  t:expect(newer.stderr, "and the schema"):contains("is schema 2")
  t:expect(newer.stdout:find("ran", 1, true), "nothing ran: " .. newer.stdout):is_nil()
  local later = eval_by_file(t, 'scratch_root = "' .. root .. '"\nlater = true\n', 'return "ran"')
  t:expect(later.code, later.stderr):equals(0)
  t:expect(later.stderr, "the unknown key is said"):contains("`later` is no key this prova reads")
end)

prova.test("a host file's root that isn't there takes the default, said once, and one that can't be written is refused", {
  proves = "where the host file's scratch_root is absent (its volume unmounted) the run goes on in the default TMPDIR with one WARN, its children told so and saying nothing; a root that is there and isn't a directory still ends the run as host infra (exit 2)",
}, function(t)
  local gone = t:tempdir("host-root-gone") .. "/unmounted/scratch"
  local r = eval_by_file(t, 'scratch_root = "' .. gone .. '"\n', 'return shell.run("printf %s/%s \\"$TMPDIR\\" \\"${PROVA_GATE_TMPDIR_SETTLED-unset}\\"").stdout')
  t:expect(r.code, r.stdout .. r.stderr):equals(0)
  t:expect(r.stderr, "the fallback is said"):contains("is absent: using the default")
  t:expect(r.stdout:find(gone, 1, true), "TMPDIR is not the absent root:\n" .. r.stdout):is_nil()
  t:expect(r.stdout, "its children are told the run settled on the default"):contains("/default")
  local _, warned = r.stderr:gsub("is absent: using the default", "")
  t:expect(warned, "said once:\n" .. r.stderr):equals(1)
  local file_root = t:tempdir("host-root-file") .. "/not-a-dir"
  fs.write(file_root, "x")
  local refused = eval_by_file(t, 'scratch_root = "' .. file_root .. '"\n', 'return "ran"')
  t:expect(refused.code, refused.stdout .. refused.stderr):equals(2)
  t:expect(refused.stderr, "names why"):contains("is not a directory")
end)
