--- `[state] service = "<name>"`, black-box: a bare name is this host's socket for that state service, in
--- the run directory (`ANEMNEZ_RUN_DIR`). With no service answering there, the run is decided exactly as
--- it is with files alone, its records stay in its files, and what the service is owed waits in the
--- outbox (`<var>/state-outbox/`) to be sent when one answers (docs/plans/INIT-DISTRIBUTED.md step 4).

local sandbox = prova.fixture("named-state-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg = root .. "/pkg"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(root .. "/run")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n[state]\nservice = "prova-state"\n')
  fs.write(pkg .. "/proofs/widget_test.lua", [[
prova.test("the widget is finished", function(t) t:expect("not yet"):equals("finished") end)
]])
  return { root = root, pkg = pkg }
end)

prova.test("a named state service with no socket leaves the verdict to the files and the record owed", {}, function(t)
  local sb = t:use(sandbox)
  local r = shell.run(prova.bin, {
    cwd = sb.pkg,
    env = { PROVA_VAR_DIR = "", ANEMNEZ_RUN_DIR = sb.root .. "/run" },
  })
  t:expect(r.code, r.stderr):equals(1)
  local kept = fs.glob(sb.pkg .. "/.prova/var", "runs/run-*.json")
  t:expect(#kept, "the red run is kept in its files"):equals(1)
  local by_kind = {}
  for _, path in ipairs(fs.glob(sb.pkg .. "/.prova/var", "state-outbox/*.json")) do
    local env = json.decode(fs.read(path))
    by_kind[env.kind] = by_kind[env.kind] or {}
    table.insert(by_kind[env.kind], env)
  end
  local runs = by_kind.runs or {}
  t:expect(#runs, "its record waits in the outbox for the service"):equals(1)
  t:expect(kept[1]):contains(runs[1].key .. ".json")
  -- The widget's own assertion failed, so the ledger's seen row is owed too (seen_red.prova.lua).
  t:expect(#(by_kind.flakes or {}), "and the ledger's append beside it"):equals(1)
end)

prova.test("a named state service with no ANEMNEZ_RUN_DIR says the fix once and keeps the run in its files", {
  proves = "D m/63990: Prova never guesses the run directory. Only the layout's resolver writes it, through each house launch. Unset, the run stays Local and says once why, with the fix (rule 15).",
}, function(t)
  local sb = t:use(sandbox)
  local r = shell.run(prova.bin, {
    cwd = sb.pkg,
    env = { PROVA_VAR_DIR = "", ANEMNEZ_RUN_DIR = "" },
  })
  t:expect(r.code, r.stderr):equals(1)
  local _, said = (r.stderr or ""):gsub("no ANEMNEZ_RUN_DIR says where its socket is", "")
  t:expect(said, "the missing variable is said once: " .. (r.stderr or "")):equals(1)
  t:expect(r.stderr, "with its fix"):contains("anemnez layout path --run")
  local kept = fs.glob(sb.pkg .. "/.prova/var", "runs/run-*.json")
  t:expect(#kept, "the red run is kept in its files"):equals(1)
  local owed = fs.glob(sb.pkg .. "/.prova/var", "state-outbox/*.json")
  t:expect(#owed, "nothing is owed to a service it never named a socket for"):equals(0)
end)
