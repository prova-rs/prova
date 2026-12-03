--- The flake ledger, black-box: a test that FAILED and PASSED on the same tree and prova is FLAKY —
--- a concurrency defect, never "load", and never green.
---
--- The contract, in one line: **a failure and a pass recorded for one test on one tree digest and
--- one prova binary make it flaky — across runs, within a `--resume`, or by the deputy's own
--- retry — and a flaky run says so in its tally, its record (`verdict: "flaky"`), and the
--- append-only `.prova/var/flakes.jsonl`, and exits non-zero unless `--flakes=warn`.**
---
--- The sandbox is a git-tracked package with one steady proof and one that is red on its first
--- execution only; each counts its executions in a file OUTSIDE the repository, so the second run is
--- over the very same tracked bytes.

local sandbox = prova.fixture("flakes-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg = root .. "/pkg"
  local counts = root .. "/counts"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(counts)
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/proofs/widget_test.lua", string.format([[
local function bump(name)
  local path = %q .. "/" .. name
  local n = fs.exists(path) and tonumber(fs.read(path)) or 0
  fs.write(path, tostring(n + 1))
  return n + 1
end

prova.test("steady", function(t) bump("steady"); t:expect(1):equals(1) end)
prova.test("flaky", function(t)
  t:expect(bump("flaky") >= 2, "red on its first execution only"):is_true()
end)
]], counts))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  return { pkg = pkg, counts = counts, root = root }
end)

--- `prova` in the package, stderr folded in: the flake verdict line is stderr.
local function run(pkg, args)
  return shell.run(prova.bin .. " " .. (args or ""), {
    cwd = pkg,
    env = { PROVA_VAR_DIR = "" },
    merge_stderr = true,
  })
end

local function record(pkg)
  return json.decode(fs.read(pkg .. "/.prova/var/last-run.json"))
end

--- The ledger's lines, decoded — `{}` when there is none.
local function ledger(pkg)
  local path = pkg .. "/.prova/var/flakes.jsonl"
  local out = {}
  if not fs.exists(path) then
    return out
  end
  for line in fs.read(path):gmatch("[^\n]+") do
    out[#out + 1] = json.decode(line)
  end
  return out
end

prova.test("red then green on one tree is FLAKY: the tally, the record, the ledger, and exit 1", {
  requires = { "git" },
  covers = "docs/design/flakes.md#the-rule",
}, function(t)
  local sb = t:use(sandbox)
  local first = run(sb.pkg)
  t:expect(first.code, first.stdout):equals(1)
  local first_id = record(sb.pkg).run_id

  local r = run(sb.pkg)
  t:expect(r.code, "a flake is a defect — it fails by default:\n" .. r.stdout):equals(1)
  t:expect(r.stdout, "the tally shouts it, apart from passed"):contains("1 passed, 0 failed, 1 FLAKY")
  t:expect(r.stdout, "the recap names it"):contains("FLAKY  widget_test › flaky")
  t:expect(r.stdout, "with the failure it passed after"):contains("red on its first execution only")
  t:expect(r.stdout, "and both runs"):contains("failed in " .. first_id)
  local rec = record(sb.pkg)
  t:expect(rec.verdict, "never green"):equals("flaky")
  t:expect(rec.executed["widget_test › flaky"]):equals("flaky")
  t:expect(rec.executed["widget_test › steady"]):equals("passed")
  t:expect(rec.summary.flaky):equals(1)

  local lines = ledger(sb.pkg)
  t:expect(#lines, "one ledger line per flake event"):equals(1)
  local e = lines[1]
  t:expect(e.kind):equals("flake")
  t:expect(e.schema):equals(1)
  t:expect(e.test):equals("widget_test › flaky")
  t:expect(e.source, "found across runs"):equals("rerun")
  t:expect(e.failed_run):equals(first_id)
  t:expect(e.passed_run):equals(rec.run_id)
  t:expect(e.tree, "keyed on the tree"):equals(rec.tree)
  t:expect(e.binary, "and the prova"):equals(rec.binary)
  t:expect(e.first_failure):contains("red on its first execution only")
  t:expect(e.deputed, "a prova leaf, not a deputed case"):equals(nil)

  -- Still the same tree: the failure is still recorded on it, so it is still flaky — and the ledger
  -- APPENDS (never truncated), keeping the first event.
  local third = run(sb.pkg)
  t:expect(third.code, third.stdout):equals(1)
  lines = ledger(sb.pkg)
  t:expect(#lines, "append-only"):equals(2)
  t:expect(lines[2].failed_run, "naming the run that FAILED, not the flaky one"):equals(first_id)
end)

prova.test("a flake's recap and its JSON name the earlier run its failure came from, never as this run's own", {
  requires = { "git" },
  proves = "ergon:E/prova-flaky-recap-names-run (J m/63537): a FLAKY recap printed the earlier run's failure, thread id and all, before saying which run it came from, so it read as this run's. The run that failed, and when it started, come first, the failure is said as that run's, and run_finished's flakes name the failing run for a reader such as Herald's bounce",
}, function(t)
  local sb = t:use(sandbox)
  run(sb.pkg)
  local first_id = record(sb.pkg).run_id
  local ms = tonumber(first_id:match("^run%-(%d+)%-"))
  local r = run(sb.pkg)
  local this_id = record(sb.pkg).run_id
  local said = r.stdout
  local named = said:find("failed in " .. first_id .. " (", 1, true)
  local failure = said:find("red on its first execution only", 1, true)
  t:expect(named ~= nil, "the failing run is named with when it started:\n" .. said):is_true()
  t:expect(failure ~= nil and named < failure, "before the failure it printed"):is_true()
  t:expect(said, "the failure is that run's"):contains("its failure there:")
  t:expect(said, "and this run passed it"):contains("passed here in " .. this_id)
  local utc = os.date("!%Y-%m-%dT%H:%M:%SZ", ms // 1000)
  t:expect(said, "its start, read from its id, in UTC"):contains(first_id .. " (" .. utc .. ")")

  local j = shell.run(prova.bin .. " --json", { cwd = sb.pkg, env = { PROVA_VAR_DIR = "" } })
  local finished
  for line in (j.stdout or ""):gmatch("[^\n]+") do
    local ok, e = pcall(json.decode, line)
    if ok and type(e) == "table" and e.type == "run_finished" then
      finished = e
    end
  end
  t:expect(finished, "a run_finished event"):never():is_nil()
  t:expect(#(finished.flakes or {}), "its flakes listed"):equals(1)
  local f = finished.flakes[1]
  t:expect(f.test):equals("widget_test › flaky")
  t:expect(f.failedRun, "the run that failed, not this one"):equals(first_id)
  t:expect(f.failedAt):equals(utc)
  t:expect(f.firstFailure):contains("red on its first execution only")
end)

prova.test("--flakes=warn reports a flake without failing — and the verdict is still flaky", {
  requires = { "git" },
  covers = "docs/design/flakes.md#exit",
}, function(t)
  local sb = t:use(sandbox)
  run(sb.pkg)
  local r = run(sb.pkg, "--flakes=warn")
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("1 FLAKY")
  t:expect(r.stdout):contains("--flakes=warn")
  t:expect(record(sb.pkg).verdict, "warn changes the exit, never the verdict"):equals("flaky")
  local bad = run(sb.pkg, "--flakes=maybe")
  t:expect(bad.code, "an unknown mode is refused"):equals(78)
end)

prova.test("a pass on a DIFFERENT tree is no flake: the code changed, so did the question", {
  requires = { "git" },
  covers = "docs/design/flakes.md#the-rule",
}, function(t)
  local sb = t:use(sandbox)
  run(sb.pkg)
  local file = sb.pkg .. "/proofs/widget_test.lua"
  fs.write(file, fs.read(file) .. "\n-- an edit\n")
  local r = run(sb.pkg)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):never():contains("FLAKY")
  local rec = record(sb.pkg)
  t:expect(rec.verdict):equals("green")
  t:expect(rec.executed["widget_test › flaky"]):equals("passed")
  t:expect(#ledger(sb.pkg), "nothing in the ledger"):equals(0)
end)

--- A package whose one proof adopts a junit account: a nextest-style retry (`<flakyFailure>` and no
--- `<failure>`) for one case. No VCS, so no history — the deputy's own mark is enough.
prova.test("a deputed case nextest retried is FLAKY, never passed", {
  covers = "docs/design/flakes.md#deputed-cases",
}, function(t)
  local dir = t:tempdir()
  fs.write(dir .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.mkdir(dir .. "/proofs")
  fs.write(dir .. "/junit.xml", [[<testsuites><testsuite name="cos-daemon::uds">
  <testcase name="tests::steady" classname="cos-daemon::uds"/>
  <testcase name="tests::bind" classname="cos-daemon::uds"><flakyFailure message="Address already in use"/></testcase>
</testsuite></testsuites>]])
  fs.write(dir .. "/proofs/adopt_test.lua", [[
prova.test("the account holds", function(t) junit.verify(t, { results = prova.root .. "/junit.xml" }) end)
]])
  local r = run(dir)
  t:expect(r.code, "flaky, so not green:\n" .. r.stdout):equals(1)
  t:expect(r.stdout, "the adopting proof itself passed — no case was red"):contains("1 passed, 0 failed, 1 FLAKY")
  t:expect(r.stdout, "junit.verify names the flaky case"):contains("cos-daemon::uds#tests::bind")
  t:expect(r.stdout, "the recap says how to reproduce it"):contains("prova stress -E 'binary_id(=cos-daemon::uds) & test(=tests::bind)'")
  local rec = record(dir)
  local outcome = {}
  for _, d in ipairs(rec.deputed) do
    outcome[d.name] = d.outcome
  end
  t:expect(outcome["tests::bind"], "the deputed row keeps it flaky"):equals("flaky")
  t:expect(outcome["tests::steady"]):equals("passed")
  t:expect(rec.verdict):equals("flaky")
  local e = ledger(dir)[1]
  t:expect(e.source):equals("junit-retry")
  t:expect(e.deputed.suite):equals("cos-daemon::uds")
  t:expect(e.deputed.name):equals("tests::bind")
  t:expect(e.first_failure):equals("Address already in use")
end)

prova.test("a deputed case red in one run and green in the next on one tree is FLAKY", {
  requires = { "git" },
  covers = "docs/design/flakes.md#deputed-cases",
}, function(t)
  local root = t:tempdir()
  local pkg = root .. "/pkg"
  fs.mkdir(pkg .. "/proofs")
  -- The accounts live OUTSIDE the repository, so the tracked tree is identical across both runs.
  fs.write(root .. "/red.xml", [[<testsuites><testsuite name="s"><testcase name="t" classname="s"><failure message="lost the race"/></testcase></testsuite></testsuites>]])
  fs.write(root .. "/green.xml", [[<testsuites><testsuite name="s"><testcase name="t" classname="s"/></testsuite></testsuites>]])
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/proofs/adopt_test.lua", string.format([[
prova.test("adopt", function(t)
  local n = %q .. "/n"
  local first = not fs.exists(n)
  fs.write(n, "1")
  junit.verify(t, { results = first and %q or %q })
end)
]], root, root .. "/red.xml", root .. "/green.xml"))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })

  t:expect(run(pkg).code):equals(1)
  local r = run(pkg)
  t:expect(r.code, r.stdout):equals(1)
  local rec = record(pkg)
  t:expect(rec.deputed[1].outcome, "re-marked flaky by the record diff"):equals("flaky")
  local by = {}
  for _, e in ipairs(rec.flakes) do
    by[e.test] = e
  end
  t:expect(by["s#t"] ~= nil, "the deputed case is a flake"):is_true()
  t:expect(by["s#t"].source):equals("rerun")
  t:expect(by["s#t"].first_failure):equals("lost the race")
  t:expect(by["adopt_test › adopt"] ~= nil, "and so is the proof that adopted it"):is_true()
end)

-- ergon:E/prova-subject-missing-is-infra: a run whose subject binary is removed mid-run failed every case that drove
-- it, and the next run with the binary back passed them, so the pair read as a hundred FLAKY (archetect, 12-01; a
-- prova sweep, 12-03, 476 at once). A case failing while the subject doesn't exist fails as infra, kind
-- subject-missing, said first, and lends nothing to the flake check. The sandbox's [runner] provisions its subject
-- as a copy of this suite's, so its proof can remove the subject (its prova.bin) while prova.bin conducts it, and
-- the next run provisions it again: one tree, one conducting binary, as in the gate that lost its build.
prova.test("a case failing while its subject is gone is infra, and its next pass is no flake", {
  requires = { "git" },
}, function(t)
  local pkg = t:tempdir() .. "/pkg"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(pkg .. "/src")
  fs.mkdir(pkg .. "/bin")
  fs.write(pkg .. "/src/marker", "sources\n")
  fs.write(pkg .. "/.gitignore", "bin/\n.prova/\n")
  fs.write(pkg .. "/prova.toml", table.concat({
    "[run]",
    'proofs = ["proofs"]',
    "[runner]",
    "build   = 'cp \"$PROVA_SRC\" bin/prova'",
    'bin     = "bin/prova"',
    'sources = ["src"]',
  }, "\n"))
  fs.write(pkg .. "/proofs/drives_test.lua", [[
prova.test("drives the subject", function(t)
  if os.getenv("SUBJECT_GONE") == "1" then
    os.remove(prova.bin)
  end
  local r = shell.run({ "sh", "-c", '"$1" --version', "sh", prova.bin })
  t:expect(r.code, r.stderr):equals(0)
end)
]])
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  local env = { PROVA_VAR_DIR = "", PROVA_SRC = prova.bin, PROVA_RUN_DEPTH = "", PROVA_SUBJECT_BIN = "" }
  local function run(gone)
    env.SUBJECT_GONE = gone and "1" or ""
    return shell.run({ prova.bin }, { cwd = pkg, env = env, merge_stderr = true })
  end
  local first = run(true)
  t:expect(first.code, first.stdout):never():equals(0)
  t:expect(first.stdout, "said first as the subject's absence"):contains("infra: the subject ")
  t:expect(first.stdout):contains("didn't exist when this case failed")
  local rec = json.decode(fs.read(pkg .. "/.prova/var/last-run.json"))
  local failure = rec.failures["drives_test › drives the subject"]
  t:expect(failure and failure.infra_kind, "recorded as infra by kind"):equals("subject-missing")
  local second = run(false)
  t:expect(second.code, second.stdout):equals(0)
  t:expect(second.stdout, "a pass after an infra failure is no flake"):never():contains("FLAKY")
end)

-- ergon:E/flake-ledger-keys-subject: a red judged on one subject binary and a green on another are two subjects, never
-- a flake: the run's fingerprint carries its subject (prova.bin) when that is another binary than the conductor. The
-- sandbox's [runner] subject is a copy of this suite's; between the runs only its mtime moves (a rebuild of the same
-- bytes), and the tree and the conducting binary stay the same. The same subject red then green is still FLAKY.
prova.test("a red on one subject and a green on its rebuild is no flake; on one subject it still is", {
  requires = { "git" },
}, function(t)
  local function sandbox(name)
    local pkg = t:tempdir() .. "/" .. name
    fs.mkdir(pkg .. "/proofs")
    fs.mkdir(pkg .. "/src")
    fs.mkdir(pkg .. "/bin")
    fs.write(pkg .. "/src/marker", "sources\n")
    fs.write(pkg .. "/.gitignore", "bin/\n.prova/\n")
    fs.write(pkg .. "/prova.toml", table.concat({
      "[run]",
      'proofs = ["proofs"]',
      "[runner]",
      "build   = 'cp \"$PROVA_SRC\" bin/prova'",
      'bin     = "bin/prova"',
      'sources = ["src"]',
    }, "\n"))
    fs.write(pkg .. "/proofs/flips_test.lua", [[
prova.test("flips", function(t)
  t:expect(os.getenv("FLIP_RED"), "red while FLIP_RED is set"):never():equals("1")
end)
]])
    shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
    shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
    return pkg
  end
  local env = { PROVA_VAR_DIR = "", PROVA_SRC = prova.bin, PROVA_RUN_DEPTH = "", PROVA_SUBJECT_BIN = "" }
  local function run(pkg, red)
    env.FLIP_RED = red and "1" or ""
    return shell.run({ prova.bin }, { cwd = pkg, env = env, merge_stderr = true })
  end

  local rebuilt = sandbox("rebuilt")
  t:expect(run(rebuilt, true).code, "red first"):never():equals(0)
  -- Another subject: the same bytes with another mtime, as a rebuild leaves it; the provision keeps it (its stamp
  -- is fresh), so only the subject moved.
  shell.run({ "touch", "-t", "202001010000", rebuilt .. "/bin/prova" }, { check = true })
  local green = run(rebuilt, false)
  t:expect(green.code, green.stdout):equals(0)
  t:expect(green.stdout, "a green on another subject pairs with no red"):never():contains("FLAKY")

  local same = sandbox("same")
  t:expect(run(same, true).code, "red first"):never():equals(0)
  local flaky = run(same, false)
  t:expect(flaky.stdout, "the same subject, red then green, is still a flake"):contains("FLAKY")
end)
