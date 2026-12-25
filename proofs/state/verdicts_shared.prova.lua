--- Verdicts and the state service, black-box: a run's verdicts go where `[state]` sends its other
--- records, owed to a named service in the outbox until one answers. `[state] take_verdicts_from`
--- turns on carrying greens other hosts earned. A leaf this host has no pass for is then asked of the
--- service, and when nothing answers, or there is no service to ask, the run says so and the leaf
--- executes (docs/plans/resume.md, "The verdict store").

local sandbox = prova.fixture("verdicts-shared-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg = root .. "/pkg"
  local counts = root .. "/counts"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(pkg .. "/src")
  fs.mkdir(root .. "/run")
  fs.mkdir(counts)
  fs.write(pkg .. "/src/a.txt", "alpha\n")
  fs.write(pkg .. "/src/b.txt", "unrelated\n")
  fs.write(pkg .. "/proofs/widget_test.lua", string.format([[
local function bump(name)
  local path = %q .. "/" .. name
  local n = fs.exists(path) and tonumber(fs.read(path)) or 0
  fs.write(path, tostring(n + 1))
  return n + 1
end
prova.test("keyed", { inputs = { "src/a.txt" } }, function(t) t:expect(1):equals(1) end)
prova.test("flaky", { inputs = { "src/a.txt" } }, function(t)
  t:expect(bump("flaky") >= 2, "red on its first execution only"):is_true()
end)
]], counts))
  local function manifest(state)
    fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n[state]\n' .. state)
  end
  manifest('service = "prova-state"\n')
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  return { root = root, pkg = pkg, manifest = manifest }
end)

local function run(sb, args)
  return shell.run(prova.bin .. " " .. (args or ""), {
    cwd = sb.pkg,
    env = { PROVA_VAR_DIR = "", ANEMNEZ_RUN_DIR = sb.root .. "/run", PROVA_REPO = "", PROVA_STAGE = "" },
    merge_stderr = true,
  })
end

local function owed(sb, kind)
  local n = 0
  for _, path in ipairs(fs.glob(sb.pkg .. "/.prova/var", "state-outbox/*.json")) do
    if json.decode(fs.read(path)).kind == kind then n = n + 1 end
  end
  return n
end

-- Every verdict owed in the outbox, decoded: an envelope's bytes are one or more JSON lines.
local function owed_verdicts(sb)
  local all = {}
  for _, path in ipairs(fs.glob(sb.pkg .. "/.prova/var", "state-outbox/*.json")) do
    local envelope = json.decode(fs.read(path))
    if envelope.kind == "verdicts" then
      for line in base64.decode(envelope.bytes):gmatch("[^\n]+") do table.insert(all, json.decode(line)) end
    end
  end
  return all
end

prova.test("a run's verdicts are owed to a named state service, beside its record", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  local first = run(sb)
  t:expect(first.stdout, "the flake is red on the first run"):contains("1 failed")
  t:expect(owed(sb, "verdicts"), "one owed verdict per keyed leaf"):equals(2)
  t:expect(owed(sb, "runs"), "beside its run record"):equals(1)
end)

prova.test("asked across hosts with no answer, the leaf executes and the run says so", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  run(sb)
  sb.manifest('service = "prova-state"\ntake_verdicts_from = ["lane:mini"]\n')
  fs.write(sb.pkg .. "/src/b.txt", "edited\n")
  local r = run(sb, "--reuse")
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "the pass this host filed is carried"):contains("1 reused (inputs unchanged)")
  t:expect(r.stdout, "the red one is asked of the service, which didn't answer")
    :contains("did not answer for other hosts' verdicts: the leaves asked for execute (1)")
  local said = {}
  for _, v in ipairs(owed_verdicts(sb)) do
    if v.why_ran then table.insert(said, v.leaf .. " " .. v.why_ran.why) end
  end
  t:expect(said, "only the leaf asked and not answered says why it ran"):equals({ "widget_test › flaky no-store-answer" })

  sb.manifest('take_verdicts_from = ["lane:mini"]\n')
  fs.write(sb.pkg .. "/src/b.txt", "edited again\n")
  fs.write(sb.pkg .. "/src/a.txt", "alpha, moved\n")
  local alone = run(sb, "--reuse")
  t:expect(alone.stdout, "no service to ask is said by name")
    :contains("[state] take_verdicts_from names writers, and no [state] service is asked")
end)
