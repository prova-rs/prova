--- `prova evidence`, `prova owed` and a deputed `junit:` address read `--record <path>...` as `attest` does
--- (docs/plans/attest-across-records.md, prova-rs/prova#8). A project whose proofs run in several CI jobs reads
--- each verb over the same records, by the same join: red in any record wins, a pass in any is evidence, infra is
--- neither, and records of two different trees are never joined.

local function sh(cmd, cwd)
  local r = shell.run(cmd, { cwd = cwd, merge_stderr = true })
  if r.code ~= 0 then error(cmd .. " failed: " .. (r.stdout or "")) end
end

--- A git package with three claims in two lanes, the way two CI jobs run them:
--- - `unit`: one proof, red when FAIL is set; one proof that needs `live` (yes only when LIVE=yes).
--- - `cluster`: one proof that adopts a junit report (JUNIT_OUTCOME passed or failed) as a deputy.
--- The junit report is written outside the package, so it never changes the tree.
local function mkpkg(ctx)
  local dir = ctx:tempdir()
  local proj = dir .. "/pkg"
  fs.mkdir(proj .. "/proofs/unit")
  fs.mkdir(proj .. "/proofs/cluster")
  fs.mkdir(proj .. "/docs")
  fs.write(proj .. "/prova.toml", [==[
[run]
proofs = ["proofs"]

[profiles.unit]
proofs = ["unit"]

[profiles.cluster]
proofs = ["cluster"]

[capabilities]
live = { command = "sh", probe = ["-c", "echo ${LIVE:-no}"], expect = "yes", version = false }

[[specs.source]]
type = "directory"
path = "docs"
]==])
  fs.write(proj .. "/docs/design.md", [[
# Design

<!-- claim: units-hold -->
The units hold.

<!-- claim: live-holds -->
It holds where it is live.

<!-- claim: cluster-holds -->
The cluster holds.
]])
  fs.write(proj .. "/proofs/unit/unit_test.lua", [[
prova.test("the units hold", { covers = "docs/design.md#units-hold" }, function(t)
  t:expect(os.getenv("FAIL") == nil, "FAIL is unset"):is_true()
end)
prova.test("live holds", { covers = "docs/design.md#live-holds", requires = { "live" } }, function(t)
  t:expect(1):equals(1)
end)
]])
  fs.write(proj .. "/proofs/cluster/cluster_test.lua", [[
prova.test("the cluster holds", { covers = "docs/design.md#cluster-holds" }, function(t)
  junit.verify(t, { results = os.getenv("JUNIT_PATH") })
end)
]])
  sh("git init -q && git add -A && git -c user.email=p@x -c user.name=p commit -q -m init", proj)
  return proj, dir
end

local function run(proj, args, env)
  return shell.run(prova.bin .. " " .. args, { cwd = proj, merge_stderr = true, env = env })
end

--- The cluster lane's run, its deputy's one case passing or failing.
local function cluster(proj, dir, record, outcome)
  local xml = dir .. "/deputy-" .. outcome .. ".xml"
  local case = outcome == "passed" and '<testcase classname="S" name="c" time="0.01"/>'
    or '<testcase classname="S" name="c" time="0.01"><failure message="boom"/></testcase>'
  fs.write(xml, '<testsuites><testsuite name="S">' .. case .. "</testsuite></testsuites>")
  return run(proj, "run cluster --record " .. dir .. "/" .. record, { JUNIT_PATH = xml })
end

--- The ATTESTED count `prova evidence --format json` reports for these args.
local function attested(proj, args)
  local r = run(proj, "evidence --format json " .. args)
  local ok, account = pcall(json.decode, r.stdout)
  if not ok then return nil, r end
  return account.attested, r
end

prova.test("evidence counts a claim proven in another job's record when both are named", function(t)
  local proj, dir = mkpkg(t)
  run(proj, "run unit --record " .. dir .. "/a.json", { LIVE = "yes" })
  cluster(proj, dir, "b.json", "passed")

  local alone = attested(proj, "--record " .. dir .. "/a.json")
  t:expect(alone, "the unit job's record attests its own two claims"):equals(2)
  local both, r = attested(proj, "--record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(both, "every claim is attested over the two records\n" .. r.stdout):equals(3)

  local console = run(proj, "evidence --record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(console.stdout, "the console names how many records it read"):contains("over 2 record(s)")
end)

prova.test("evidence over records: red in any record wins", function(t)
  local proj, dir = mkpkg(t)
  run(proj, "run unit --record " .. dir .. "/a.json", { LIVE = "yes" })
  run(proj, "run unit --record " .. dir .. "/b.json", { LIVE = "yes", FAIL = "1" })
  local n, r = attested(proj, "--record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(n, "the unit claim failed in b, so only the live one is attested\n" .. r.stdout):equals(1)
end)

prova.test("evidence refuses records of two different trees, and a record that isn't there", function(t)
  local proj, dir = mkpkg(t)
  run(proj, "run unit --record " .. dir .. "/a.json")
  fs.write(proj .. "/docs/design.md", fs.read(proj .. "/docs/design.md") .. "\nAn edit between the two jobs.\n")
  cluster(proj, dir, "b.json", "passed")
  local r = run(proj, "evidence --record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(r.code, "a config refusal"):equals(78)
  t:expect(r.stdout, "the mismatch is named"):contains("different trees")

  local missing = run(proj, "evidence --record " .. dir .. "/missing.json")
  t:expect(missing.code, "a record that doesn't load is refused, never read as no run"):equals(78)
  t:expect(missing.stdout):contains("missing.json")
end)

prova.test("owed over records: a claim gated in one job and proven in another is not owed", {
  proves = "owed read the last run alone, so a claim held back by one job's host stayed GATED though another job proved it",
}, function(t)
  local proj, dir = mkpkg(t)
  run(proj, "run unit --record " .. dir .. "/a.json")
  run(proj, "run unit --record " .. dir .. "/b.json", { LIVE = "yes" })

  local alone = run(proj, "owed --record " .. dir .. "/a.json")
  t:expect(alone.stdout, "gated in a alone, it is owed a run\n" .. alone.stdout):contains("GATED")
  local both = run(proj, "owed --record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(both.stdout, "b proved it, so nothing is owed for it\n" .. both.stdout):never():contains("GATED")

  local missing = run(proj, "owed --record " .. dir .. "/missing.json")
  t:expect(missing.code, "owed refuses a record that doesn't load"):equals(78)
end)

prova.test("a deputed junit: address attests over records", {
  proves = "a junit: address was refused under --record, so a deputy run in its own CI job could not be gated on",
}, function(t)
  local proj, dir = mkpkg(t)
  run(proj, "run unit --record " .. dir .. "/a.json")
  cluster(proj, dir, "b.json", "passed")
  cluster(proj, dir, "c.json", "failed")

  local a = run(proj, "attest junit:S#c --record " .. dir .. "/a.json")
  t:expect(a.code, "the unit job never ran the deputy: no evidence\n" .. a.stdout):equals(1)
  local ab = run(proj, "attest junit:S#c --record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(ab.code, "the cluster job's pass attests it\n" .. ab.stdout):equals(0)
  t:expect(ab.stdout, "naming the run that carried it"):contains("run-")
  local bc = run(proj, "attest junit:S#c --record " .. dir .. "/b.json --record " .. dir .. "/c.json")
  t:expect(bc.code, "red in any record wins\n" .. bc.stdout):equals(1)
  t:expect(bc.stdout, "said with both outcomes"):contains("passed in run-")
end)
