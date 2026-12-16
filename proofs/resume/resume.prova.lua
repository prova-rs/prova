--- `--resume` (docs/plans/resume.md#phase-1a), black-box: a red run costs its failures, not the suite.
---
--- The contract, in one line: **a pass is carried forward only over the identical tree, the same
--- prova and the same lane, and the record says it was carried, never that it ran.** Every other
--- case REFUSES, exit 2, naming why: a resume that quietly ran everything would hold its caller for
--- the whole suite while it believed it was resuming.
---
--- The sandbox is a git-tracked package with two steady proofs and one flake. Each counts its own
--- executions in a file OUTSIDE the repository, so a second run can go green over the same tracked
--- bytes, and a reused proof is SEEN not to execute (its counter stays put).

local sandbox = prova.fixture("resume-sandbox", Scope.Test, function(ctx)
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

prova.test("steady one", function(t) bump("one"); t:expect(1):equals(1) end)
prova.test("steady two", function(t) bump("two"); t:expect(2):equals(2) end)
prova.test("flaky", function(t)
  -- What the run tells a deputy about itself (docs/plans/resume.md#phase-1b), as it saw it.
  fs.write(%q .. "/facts", (prova.run_id or "nil") .. " " .. (prova.resume and prova.resume.from or "nil"))
  t:expect(bump("flaky") >= 2, "red on its first execution only"):is_true()
end)
]], counts, counts))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  return { pkg = pkg, counts = counts }
end)

--- `prova` in the package, stderr folded in: the refusals are stderr, and they are the assertions.
local function run(pkg, args)
  return shell.run(prova.bin .. " " .. (args or ""), {
    cwd = pkg,
    env = { PROVA_VAR_DIR = "" },
    merge_stderr = true,
  })
end

local function count(sb, name)
  local path = sb.counts .. "/" .. name
  return fs.exists(path) and tonumber(fs.read(path)) or 0
end

local function record(sb)
  return json.decode(fs.read(sb.pkg .. "/.prova/var/last-run.json"))
end

prova.test("a resume executes only what did not pass, and carries the rest forward as reused", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  local first = run(sb.pkg)
  t:expect(first.stdout, "the flake is red on the first run"):contains("1 failed")
  local first_id = record(sb).run_id
  t:expect(first_id ~= nil and first_id ~= "", "the record names its run"):is_true()

  local r = run(sb.pkg, "--resume")
  -- The red one passes when re-run over the SAME tree: that is a flake, never a green resume.
  t:expect(r.code, "a resume never greens a flake:\n" .. r.stdout):equals(1)
  t:expect(r.stdout, "says how much it carried"):contains("2 reused (same tree)")
  t:expect(r.stdout, "and counts the flake apart from passed"):contains("0 passed, 0 failed, 1 FLAKY")
  t:expect(count(sb, "one"), "a reused proof did NOT execute again"):equals(1)
  t:expect(count(sb, "flaky"), "the red one did"):equals(2)

  local rec = record(sb)
  t:expect(rec.executed["widget_test › steady one"], "spelled reused, never passed"):equals("reused")
  t:expect(rec.executed["widget_test › flaky"], "the re-executed red is flaky"):equals("flaky")
  t:expect(rec.verdict):equals("flaky")
  t:expect(rec.flakes[1].source, "found by the resume"):equals("resume")
  t:expect(rec.flakes[1].failed_run):equals(first_id)
  t:expect(rec.reused_from["widget_test › steady one"], "naming the run that executed it"):equals(first_id)
  t:expect(rec.summary.reused, "and counted apart from passed"):equals(2)
end)

-- Herald signs a release on a gate's record and its JSON stream, and resumes one that only the host failed (R m/87036).
prova.test("a resumed run answers for every leaf: each carried one is said with its run, and its claims still count", {
  proves = "a claim proven only by carried leaves vanished from the record, and the JSON stream never named them",
  requires = { "git" },
}, function(t)
  local pkg, marker = t:tempdir("whole") .. "/pkg", t:tempdir("marker") .. "/ready"
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/proofs/claims_test.lua", string.format([[
prova.test("one", { tags = { "claim:x/one" } }, function(t) t:expect(1):equals(1) end)
prova.flow("steps", { tags = { "claim:x/flow" } }, function(f)
  f:step("first", function(t) t:expect(1):equals(1) end)
  f:step("second", function(t) t:expect(1):equals(1) end)
end)
prova.test("needs the host", { tags = { "claim:x/two" } }, function(t)
  if not fs.exists(%q) then prova.infra("the host was busy") end
  t:expect(1):equals(1)
end)
]], marker))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  local function go(...)
    return shell.run({ prova.bin, ... }, { cwd = pkg, env = { PROVA_VAR_DIR = "" } })
  end
  local function last() return json.decode(fs.read(pkg .. "/.prova/var/last-run.json")) end

  t:expect(go().code, "only the host failed it"):equals(2)
  local origin = last()
  t:expect(origin.claims["x/one"].verdict):equals("proven")
  t:expect(origin.claims["x/two"].verdict, "judged by nothing yet"):equals("unjudged")

  fs.write(marker, "")
  local r = go("--resume", "--format", "json")
  t:expect(r.code, r.stderr):equals(0)
  local said = {}
  for line in r.stdout:gmatch("[^\n]+") do
    local e = json.decode(line)
    if e.type == "node_reused" or e.type == "node_finished" then said[e.path] = e end
  end
  for _, path in ipairs({ "one", "steps › first", "steps › second" }) do
    local e = said[path] or {}
    t:expect(e.type, path .. " is carried, never said to have run"):equals("node_reused")
    t:expect(e.from, path .. " names the run that executed it"):equals(origin.run_id)
    t:expect(e.warrant):equals("same-tree")
  end
  t:expect(said["one"].tags[1], "its tags, as a finished leaf says them"):equals("claim:x/one")
  t:expect(said["needs the host"].type, "what the host failed ran"):equals("node_finished")

  local rec = last()
  for _, claim in ipairs({ "x/one", "x/flow", "x/two" }) do
    t:expect((rec.claims[claim] or {}).verdict, claim .. " in the resumed record"):equals("proven")
  end
  t:expect(#rec.claims["x/flow"].proofs, "by both its steps"):equals(2)
end)

-- R m/87582: the resumed record's `deputed` was [], and nothing said the green rested on cases another run holds.
prova.test("a resumed record says which run holds the deputed cases its carried leaves adopted", {
  proves = "a resumed run's empty deputed account read as no cases at all",
  requires = { "git" },
}, function(t)
  local pkg, marker = t:tempdir("deputed") .. "/pkg", t:tempdir("marker") .. "/ready"
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/in.txt", "1")
  fs.write(pkg .. "/junit.xml", '<testsuites><testsuite name="s"><testcase classname="s" name="a"/>'
    .. '<testcase classname="s" name="b"/></testsuite></testsuites>')
  fs.write(pkg .. "/proofs/deputy_test.lua", string.format([[
local junit = require("junit")
prova.test("adopts", function(t) junit.verify(t, { results = prova.root .. "/junit.xml" }) end)
prova.test("adopts by inputs", { inputs = { "in.txt" } }, function(t)
  junit.verify(t, { results = prova.root .. "/junit.xml" })
end)
prova.test("plain", function(t) t:expect(1):equals(1) end)
prova.test("needs the host", function(t)
  if not fs.exists(%q) then prova.infra("the host was busy") end
  t:expect(1):equals(1)
end)
]], marker))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  local function go(...)
    return shell.run({ prova.bin, ... }, { cwd = pkg, env = { PROVA_VAR_DIR = "" }, merge_stderr = true })
  end
  local function last() return json.decode(fs.read(pkg .. "/.prova/var/last-run.json")) end
  local BY_TREE, BY_INPUTS = "deputy_test › adopts", "deputy_test › adopts by inputs"

  local first = go()
  t:expect(first.code, first.stdout):equals(2)
  local origin = last()
  t:expect(#origin.deputed, "each adopter adopts both cases"):equals(4)
  t:expect(origin.deputed_elsewhere, "nothing was carried"):equals(nil)

  -- A resume of a resume: the first run is named by both, as reused_from names it.
  for _, which in ipairs({ "a resume", "a resume of it" }) do
    local r = go("--resume")
    t:expect(r.code, which .. ": " .. r.stdout):equals(2)
    local rec = last()
    t:expect(#rec.deputed, which .. " adopts none"):equals(0)
    for _, leaf in ipairs({ BY_TREE, BY_INPUTS }) do
      local at = (rec.deputed_elsewhere or {})[leaf] or {}
      t:expect(at.run, which .. ", " .. leaf):equals(origin.run_id)
      t:expect(at.cases, which .. ", " .. leaf):equals(2)
    end
    t:expect(rec.deputed_elsewhere["deputy_test › plain"], "a leaf that adopted none says none"):equals(nil)
  end
  t:expect(go("attest", "junit:s#a").stdout, "attest names the run to read"):contains(origin.run_id)

  -- Another tree, so only the declared inputs carry: the same two facts, from the store.
  fs.write(marker, "")
  -- Any byte outside the inputs makes another tree; not a new test, which would be owed a red of its own.
  fs.write(pkg .. "/notes.txt", "another tree\n")
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  local r = go("--reuse")
  t:expect(r.code, r.stdout):equals(0)
  local rec = last()
  t:expect(rec.deputed_elsewhere[BY_INPUTS].run, "carried by its inputs"):equals(origin.run_id)
  t:expect(rec.deputed_elsewhere[BY_INPUTS].cases):equals(2)
  t:expect(rec.deputed_elsewhere[BY_TREE], "it ran again here"):equals(nil)
  t:expect(#rec.deputed, "and adopted its own"):equals(2)
end)

prova.test("a conduct sees its own run id, and — only when resuming — the run it resumes", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  run(sb.pkg)
  local first_id = record(sb).run_id
  t:expect(fs.read(sb.counts .. "/facts"), "a plain run: its id, and no resume"):equals(first_id .. " nil")
  run(sb.pkg, "--resume")
  local second_id = record(sb).run_id
  t:expect(second_id ~= first_id, "every run is its own"):is_true()
  t:expect(fs.read(sb.counts .. "/facts"), "a resumed run names the run it resumes")
    :equals(second_id .. " " .. first_id)
end)

prova.test("a resume of a resume keeps the ORIGIN of every carried pass", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  run(sb.pkg)
  local first_id = record(sb).run_id
  run(sb.pkg, "--resume")
  local second_id = record(sb).run_id

  local r = run(sb.pkg, "--resume")
  t:expect(r.stdout, "the steady passes carried, the flake never"):contains("2 reused (same tree)")
  local rec = record(sb)
  t:expect(rec.reused_from["widget_test › steady one"], "passed in the first run"):equals(first_id)
  t:expect(rec.reused_from["widget_test › flaky"], "a flaky pass is never lent to a resume"):equals(nil)
  t:expect(rec.executed["widget_test › flaky"], "and stays flaky on this tree"):equals("flaky")
  t:expect(rec.flakes[1].failed_run, "naming the run that FAILED it, not the flaky one"):equals(first_id)
  t:expect(second_id ~= first_id):is_true()
  t:expect(count(sb, "one"), "and never executed again"):equals(1)
end)

prova.test("an edited tracked file REFUSES the resume, naming why, and executes nothing", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  run(sb.pkg)
  local file = sb.pkg .. "/proofs/widget_test.lua"
  fs.write(file, fs.read(file) .. "\n-- an edit\n")

  local r = run(sb.pkg, "--resume")
  t:expect(r.code, "a refusal, not a run"):equals(78)
  t:expect(r.stdout, "names the cause"):contains("tracked tree changed")
  t:expect(r.stdout, "and teaches the alternatives"):contains("--last-failed")
  t:expect(count(sb, "one"), "nothing executed"):equals(1)
end)

--- A package whose runs read a SIBLING checkout (a build that links it by path) declares it in
--- `[resume] roots`; the fingerprint then covers the sibling's tracked tree too.
local with_sibling = prova.fixture("resume-sibling-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg, sib = root .. "/pkg", root .. "/sib"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(sib)
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[resume]\nroots = ["../sib"]\n')
  fs.write(pkg .. "/proofs/ok_test.lua", 'prova.test("holds", function(t) t:expect(1):equals(1) end)\n')
  fs.write(sib .. "/lib.txt", "v1\n")
  for _, dir in ipairs({ pkg, sib }) do
    shell.run({ "git", "init", "-q" }, { cwd = dir, check = true })
    shell.run({ "git", "add", "-A" }, { cwd = dir, check = true })
  end
  return { pkg = pkg, sib = sib }
end)

prova.test("an edit to a declared SIBLING root refuses the resume, naming the change", {
  requires = { "git" },
}, function(t)
  local sb = t:use(with_sibling)
  local first = run(sb.pkg)
  t:expect(first.code, first.stdout):equals(0)
  t:expect(run(sb.pkg, "--resume").code, "an untouched sibling resumes"):equals(0)

  fs.write(sb.sib .. "/lib.txt", "v2\n")
  local r = run(sb.pkg, "--resume")
  t:expect(r.code, "the sibling's bytes changed, so nothing may be carried"):equals(78)
  t:expect(r.stdout, "names why"):contains("tracked tree changed")
end)

prova.test("a narrowed resume, or one with nothing journaled, REFUSES", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  local none = run(sb.pkg, "--resume")
  t:expect(none.code, "nothing to resume from"):equals(78)
  t:expect(none.stdout):contains("no earlier run of this lane")
  t:expect(count(sb, "one"), "and nothing ran"):equals(0)

  run(sb.pkg)
  local narrowed = run(sb.pkg, "-k steady --resume")
  t:expect(narrowed.code, "a resume carries a whole lane"):equals(78)
  t:expect(narrowed.stdout):contains("narrow")
end)
