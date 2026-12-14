--- `prova attest --record <path>...` — one verdict over several CI jobs (docs/plans/attest-across-records.md).
---
--- A project whose proofs run in more than one job (a unit leg per architecture, a cluster lane of its
--- own) emits one record per job. The gate reads them together: a proof that ran in ANY named record is
--- evidence, red in any wins, an infra case is neither, and records of two different trees are never
--- joined. Records are written outside the package: a file the VCS doesn't ignore is part of the tree.

local function sh(cmd, cwd)
  local r = shell.run(cmd, { cwd = cwd, merge_stderr = true })
  if r.code ~= 0 then error(cmd .. " failed: " .. (r.stdout or "")) end
end

--- A git package with two claims, one proof each, in two lanes (`unit` and `cluster` profiles) the way
--- two CI jobs run them. A filtered run (`--tags`, `--node`, `-k`) is partial, so it can't be joined. FAIL / INFRA in the environment turn the unit proof red or infra.
local function mkpkg(ctx)
  local dir = ctx:tempdir()
  local proj = dir .. "/pkg"
  fs.mkdir(proj .. "/proofs/unit")
  fs.mkdir(proj .. "/proofs/cluster")
  fs.mkdir(proj .. "/docs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[profiles.unit]\nproofs = ["unit"]\n\n'
    .. '[profiles.cluster]\nproofs = ["cluster"]\n\n[[specs.source]]\ntype = "directory"\npath = "docs"\n')
  fs.write(proj .. "/docs/design.md", [[
# Design

<!-- claim: units-hold -->
The units hold.

<!-- claim: cluster-holds -->
The cluster holds.
]])
  fs.write(proj .. "/proofs/unit/unit_test.lua", [[
prova.test("the units hold", { covers = "docs/design.md#units-hold" }, function(t)
  if os.getenv("INFRA") then prova.infra("the host was starved") end
  t:expect(os.getenv("FAIL") == nil, "FAIL is unset"):is_true()
end)
]])
  fs.write(proj .. "/proofs/cluster/cluster_test.lua", [[
prova.test("the cluster holds", { covers = "docs/design.md#cluster-holds" }, function(t)
  t:expect(1):equals(1)
end)
]])
  sh("git init -q && git add -A && git -c user.email=p@x -c user.name=p commit -q -m init", proj)
  return proj, dir
end

local function run(proj, args, env)
  return shell.run(prova.bin .. " " .. args, { cwd = proj, merge_stderr = true, env = env })
end

prova.test("a claim proven only in another job's record is attested when both records are named", function(t)
  local proj, dir = mkpkg(t)
  run(proj, "run unit --record " .. dir .. "/a.json")
  run(proj, "run cluster --record " .. dir .. "/b.json")

  local alone = run(proj, "attest --record " .. dir .. "/a.json")
  t:expect(alone.code, "the unit job's record alone can't attest the cluster claim"):equals(1)

  local both = run(proj, "attest --record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(both.code, "every claim is attested over the two records\n" .. both.stdout):equals(0)
  t:expect(both.stdout, "the header counts the records"):contains("over 2 record(s)")
end)

prova.test("a proof that passed in one record and failed in another reads red, naming both runs", function(t)
  local proj, dir = mkpkg(t)
  run(proj, "--record " .. dir .. "/a.json")
  run(proj, "--record " .. dir .. "/b.json", { FAIL = "1" })
  local r = run(proj, "attest --record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(r.code, "red in any record wins"):equals(1)
  t:expect(r.stdout, "both outcomes are said"):contains("passed in run-")
  t:expect(r.stdout):contains("failed in run-")
end)

prova.test("an infra case is neither red nor evidence: a pass elsewhere still attests", {
  proves = "a starved leg says the host couldn't judge, not that the proof is wrong (E, 2026-12-09)",
}, function(t)
  local proj, dir = mkpkg(t)
  run(proj, "--record " .. dir .. "/a.json", { INFRA = "1" })
  run(proj, "--record " .. dir .. "/b.json")

  local both = run(proj, "attest --record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(both.code, "the pass in b attests over a's infra\n" .. both.stdout):equals(0)

  local alone = run(proj, "attest --record " .. dir .. "/a.json")
  t:expect(alone.code, "infra alone is no evidence"):equals(1)
  t:expect(alone.stdout, "said as infra, not as a failure"):contains("infra in run-")
end)

prova.test("records of two different trees are refused by name, never joined", function(t)
  local proj, dir = mkpkg(t)
  run(proj, "run unit --record " .. dir .. "/a.json")
  fs.write(proj .. "/docs/design.md", fs.read(proj .. "/docs/design.md") .. "\nAn edit between the two jobs.\n")
  run(proj, "run cluster --record " .. dir .. "/b.json")
  local r = run(proj, "attest --record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(r.code, "a config refusal"):equals(78)
  t:expect(r.stdout, "the mismatch is named"):contains("different trees")
end)

prova.test("a filtered run's record is refused by name, though it ran on the same tree", {
  proves = "a filter may reach the cases a proof adopts from another runner, so its pass can stand for a few of them; joined, it would attest a claim most of whose cases never ran",
}, function(t)
  local proj, dir = mkpkg(t)
  run(proj, "--node 'unit_test › the units hold' --record " .. dir .. "/a.json")
  run(proj, "run cluster --record " .. dir .. "/b.json")
  local r = run(proj, "attest --record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(r.code, "a config refusal"):equals(78)
  t:expect(r.stdout, "the filter is named"):matches("was narrowed %(%-%-node .-%), so it can't be joined")
end)

prova.test("a run of named files joins: each file it names ran whole", function(t)
  local proj, dir = mkpkg(t)
  run(proj, "proofs/unit --record " .. dir .. "/a.json")
  run(proj, "run cluster --record " .. dir .. "/b.json")
  local r = run(proj, "attest --record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(r.code, r.stdout):equals(0)
end)

prova.test("a named record that doesn't exist is refused, not skipped", function(t)
  local proj, dir = mkpkg(t)
  run(proj, "--record " .. dir .. "/a.json")
  local r = run(proj, "attest --record " .. dir .. "/a.json --record " .. dir .. "/missing.json")
  t:expect(r.code, "a missing record must turn the gate red, never shrink the evidence"):equals(78)
  t:expect(r.stdout):contains("missing.json")
end)
