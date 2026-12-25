--- A run's verdicts (docs/plans/resume.md, "The verdict store"), black-box: every run writes one
--- verdict per leaf it keyed, read back the way a reader reads the log, one JSON line each. A pass
--- executed here is green; a carry names the run that executed it; a red is written as a red, so it is
--- never carried; a leaf with no inputs writes none. The repo and the stage are the conductor's to say
--- (`PROVA_REPO`, `PROVA_STAGE`), and a stage this build can't read writes nothing, said by name.

local sandbox = prova.fixture("verdicts-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg = root .. "/pkg"
  local counts = root .. "/counts"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(pkg .. "/src")
  fs.mkdir(counts)
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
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
prova.test("plain", function(t) t:expect(1):equals(1) end)
prova.test("flaky", { inputs = { "src/a.txt" } }, function(t)
  t:expect(bump("flaky") >= 2, "red on its first execution only"):is_true()
end)
]], counts))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  return { pkg = pkg }
end)

local function run(pkg, args, env)
  local e = { PROVA_VAR_DIR = "", PROVA_REPO = "", PROVA_STAGE = "" }
  for k, v in pairs(env or {}) do e[k] = v end
  return shell.run(prova.bin .. " " .. (args or ""), { cwd = pkg, env = e, merge_stderr = true })
end

--- Every verdict in the log, by leaf, from the line after `skip` on.
local function verdicts(sb, skip)
  local path = sb.pkg .. "/.prova/var/verdicts.jsonl"
  local by, n = {}, 0
  if not fs.exists(path) then return by, 0 end
  for line in fs.read(path):gmatch("[^\n]+") do
    n = n + 1
    if n > (skip or 0) then
      local v = json.decode(line)
      by[v.leaf] = v
    end
  end
  return by, n
end

local function run_id(sb)
  return json.decode(fs.read(sb.pkg .. "/.prova/var/last-run.json")).run_id
end

prova.test("a run writes a verdict per keyed leaf, and a carry names its source", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  local first = run(sb.pkg)
  t:expect(first.stdout, "the flake is red on the first run"):contains("1 failed")
  local first_id = run_id(sb)
  local v, lines = verdicts(sb)
  t:expect(lines, "one line per keyed leaf, none for the plain one"):equals(2)
  t:expect(v["widget_test › plain"], "a leaf with no inputs writes none"):equals(nil)
  local keyed = v["widget_test › keyed"]
  t:expect(keyed.outcome):equals("passed")
  t:expect(keyed.earned.how):equals("executed")
  t:expect(keyed.job, "the run that wrote it"):equals(first_id)
  t:expect(keyed.stage, "local unless the conductor says"):equals("local")
  t:expect(keyed.repo, "the package directory's name unless the conductor says"):equals("pkg")
  t:expect(#keyed.key > 0 and #keyed.tree > 0 and #keyed.host > 0, "keyed, on its tree and host"):is_true()
  t:expect(keyed.writer, "the writer is the store's to attest, never the run's"):equals(nil)
  t:expect(v["widget_test › flaky"].outcome, "a red is written as a red"):equals("failed")

  fs.write(sb.pkg .. "/src/b.txt", "edited\n")
  local second = run(sb.pkg, "--reuse", { PROVA_STAGE = "sweep", PROVA_REPO = "widgets" })
  t:expect(second.code, second.stdout):equals(0)
  local w, total = verdicts(sb, lines)
  t:expect(total - lines, "the second run's own two"):equals(2)
  local carried = w["widget_test › keyed"]
  t:expect(carried.outcome):equals("passed")
  t:expect(carried.earned.how, "a carry, never an execution"):equals("carried")
  t:expect(carried.earned.job, "naming the run that executed it"):equals(first_id)
  t:expect(carried.key, "under the same key"):equals(keyed.key)
  t:expect(carried.stage):equals("sweep")
  t:expect(carried.repo):equals("widgets")
  t:expect(w["widget_test › flaky"].earned.how, "the flake executed again"):equals("executed")
  t:expect(w["widget_test › flaky"].outcome):equals("passed")

  local bad = run(sb.pkg, "", { PROVA_STAGE = "staging" })
  t:expect(bad.stdout, "a stage it can't read is said by name"):contains('PROVA_STAGE="staging" is no stage')
  local _, after = verdicts(sb)
  t:expect(after, "and writes nothing"):equals(total)
end)
