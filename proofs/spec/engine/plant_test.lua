--- Plants: `prova tests falsify --patch`, a defect planted in the clean tree to prove rows can fail.
---
--- `falsified_by` declares a mutation in the proof. A plant is the other half: any diff, applied
--- exactly to the working tree, then every selected row is run with its verdict inverted, and the
--- tree is restored byte for byte on every exit. These rows drive the subject binary end to end, in
--- a committed scratch project, so what they judge is the verb a person types, not its parts.

--- A committed project, fresh per test: a plant holds its tree alone, and each row leaves it
--- restored, which is one of the things judged.
local project = prova.fixture("plant-project", Scope.Test, function(ctx)
  local pkg = ctx:tempdir() .. "/pkg"
  fs.mkdir(pkg .. "/proofs")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/.gitignore", ".luarc.json\n.prova/\n")
  fs.write(pkg .. "/value.lua", "return 1\n")
  fs.write(pkg .. "/proofs/v_test.lua", [[
prova.test("the value is one", function(t)
  t:expect(dofile(prova.root .. "/value.lua")):equals(1)
end)

prova.test("arithmetic holds", function(t)
  t:expect(2 + 2):equals(4)
end)
]])
  local git = function(args)
    local cmd = { "git", "-c", "user.email=plant@prova.invalid", "-c", "user.name=plant" }
    for _, a in ipairs(args) do
      cmd[#cmd + 1] = a
    end
    shell.run(cmd, { cwd = pkg, check = true })
  end
  git({ "init", "-q" })
  git({ "add", "-A" })
  git({ "commit", "-qm", "the clean tree" })
  -- Two diffs beside the tree, never in it: one that bites the value, one whose context is stale.
  local bite = ctx:tempdir() .. "/bite.diff"
  fs.write(bite, "--- a/value.lua\n+++ b/value.lua\n@@ -1 +1 @@\n-return 1\n+return 2\n")
  local stale = ctx:tempdir() .. "/stale.diff"
  fs.write(stale, "--- a/value.lua\n+++ b/value.lua\n@@ -1 +1 @@\n-return 7\n+return 2\n")
  return { pkg = pkg, bite = bite, stale = stale }
end)

local function plant(pkg, args)
  local cmd = { prova.bin, "tests", "falsify" }
  for _, a in ipairs(args) do
    cmd[#cmd + 1] = a
  end
  return shell.run(cmd, { cwd = pkg, env = { PROVA_VAR_DIR = "" }, merge_stderr = true })
end

local function restored(t, p)
  t:expect(fs.read(p.pkg .. "/value.lua"), "the planted file is restored byte for byte"):equals("return 1\n")
  local status = shell.run({ "git", "status", "--porcelain" }, { cwd = p.pkg })
  t:expect(status.stdout, "and the tree is the one it found"):equals("")
end

prova.test("a plant that turns its row red passes, and restores the tree", {
  proves = "the inversion under a plant: red is the passing verdict, said in the last line with the run it came from, and the tree comes back as it was",
}, function(t)
  local p = t:use(project)
  local r = plant(p.pkg, { "--patch", p.bite, "-k", "value is one" })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):matches("plant plant%-[%w%-]+: red on 1 of 1 run %(run%-[%w%-]+%); tree restored")
  restored(t, p)
end)

prova.test("a row that survives the plant is vacuous, by name", {
  proves = "a row the plant cannot turn red asserts nothing about what was planted: the plant fails and names it, and still restores the tree",
}, function(t)
  local p = t:use(project)
  local r = plant(p.pkg, { "--patch", p.bite, "-k", "arithmetic" })
  t:expect(r.code, "a vacuous plant fails"):never():equals(0)
  t:expect(r.stdout):contains("red on 0 of 1 run; VACUOUS on run-")
  t:expect(r.stdout):contains("v_test › arithmetic holds survived the plant")
  restored(t, p)
end)

prova.test("a plant judged over several runs says each", {
  proves = "--runs N judges the plant N times, each its own run, and passes only when every one was red",
}, function(t)
  local p = t:use(project)
  local r = plant(p.pkg, { "--patch", p.bite, "-k", "value is one", "--runs", "2" })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):matches("red on 2 of 2 runs %(run%-[%w%-]+, run%-[%w%-]+%); tree restored")
  restored(t, p)
end)

prova.test("a patch whose context does not match plants nothing", {
  proves = "a plant applies exactly or not at all: a stale hunk is refused naming the file, the line, and both texts, and the tree is untouched",
}, function(t)
  local p = t:use(project)
  local r = plant(p.pkg, { "--patch", p.stale, "-k", "value is one" })
  t:expect(r.code, "refused"):never():equals(0)
  t:expect(r.stdout):contains("does not apply, so nothing was planted")
  t:expect(r.stdout):contains('the patch expects "return 7\\n", the file has "return 1\\n"')
  restored(t, p)
end)

prova.test("a plant in a dirty tree is refused by name", {
  proves = "a plant restores the tree it found, so it never starts beside uncommitted work: the refusal names what is in the way and the fix",
}, function(t)
  local p = t:use(project)
  fs.write(p.pkg .. "/stray", "work in progress\n")
  local r = plant(p.pkg, { "--patch", p.bite, "-k", "value is one" })
  t:expect(r.code, "refused"):never():equals(0)
  t:expect(r.stdout):contains("the working tree is not clean (stray)")
  t:expect(r.stdout):contains("commit or stash them first")
  t:expect(fs.read(p.pkg .. "/value.lua"), "nothing was planted"):equals("return 1\n")
end)

prova.test("a row already red on the clean tree is refused before any plant", {
  proves = "a row red before the plant proves nothing by staying red, so the plant is refused naming it, and nothing is planted",
}, function(t)
  local p = t:use(project)
  -- The row is committed expecting 3: the clean tree already fails the row the plant would judge,
  -- while the patch still applies to value.lua.
  local proof = p.pkg .. "/proofs/v_test.lua"
  fs.write(proof, (fs.read(proof):gsub(":equals%(1%)", ":equals(3)")))
  shell.run({ "git", "-c", "user.email=plant@prova.invalid", "-c", "user.name=plant", "commit", "-qam", "red" },
    { cwd = p.pkg, check = true })
  local r = plant(p.pkg, { "--patch", p.bite, "-k", "value is one" })
  t:expect(r.code, "refused"):never():equals(0)
  t:expect(r.stdout):contains("not green on the clean tree, so nothing was planted")
  t:expect(fs.read(p.pkg .. "/value.lua"), "nothing was planted"):equals("return 1\n")
end)

prova.test("a plant that creates a file in a new directory leaves no directory behind", {
  proves = "git tracks no empty directory, so `git status` read clean while the tree still differed: the \
restore removes every directory the plant made, and only those",
}, function(t)
  local p = t:use(project)
  -- A pre-existing empty directory the plant must not touch: it was the user's, not the plant's.
  fs.mkdir(p.pkg .. "/mine")
  local nested = p.pkg .. "/../nested.diff"
  fs.write(nested, "--- /dev/null\n+++ b/pkg2/deep/new.lua\n@@ -0,0 +1 @@\n+return 2\n"
    .. "--- a/value.lua\n+++ b/value.lua\n@@ -1 +1 @@\n-return 1\n+return 2\n")
  local r = plant(p.pkg, { "--patch", nested, "-k", "value is one" })
  t:expect(r.code, r.stdout):equals(0)
  restored(t, p)
  t:expect(fs.exists(p.pkg .. "/pkg2"), "the directories the plant made are gone"):equals(false)
  t:expect(fs.exists(p.pkg .. "/mine"), "a directory the plant didn't make stays"):equals(true)
end)

prova.test("a row pulled in only as a dependency runs uninverted and gates as usual", {
  covers = "docs/design/lifecycle.md#falsify-judges-only-the-selection",
  proves = "only the selected rows are judged (prova-rs/prova#9): a setup row the selection depends on survives a \
defect planted in what its dependent checks, and before this it was inverted into a vacuous failure that skipped \
the very row that caught the defect",
}, function(t)
  local p = t:use(project)
  fs.write(p.pkg .. "/proofs/dep_test.lua", [[
local setup = prova.test("setup finds the value file", function(t)
  t:expect(fs.exists(prova.root .. "/value.lua")):equals(true)
end)

prova.test("the dependent reads one", { depends_on = { setup } }, function(t)
  t:expect(dofile(prova.root .. "/value.lua")):equals(1)
end)
]])
  shell.run({ "git", "-c", "user.email=plant@prova.invalid", "-c", "user.name=plant", "add", "-A" }, { cwd = p.pkg, check = true })
  shell.run({ "git", "-c", "user.email=plant@prova.invalid", "-c", "user.name=plant", "commit", "-qm", "a dependency" },
    { cwd = p.pkg, check = true })
  local r = plant(p.pkg, { "--patch", p.bite, "--node", "the dependent reads one" })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):matches("red on 1 of 1 run %(run%-[%w%-]+%); tree restored")
  t:expect(r.stdout, "the setup row is not judged"):never():contains("setup finds the value file survived")
  t:expect(r.stdout, "and gates its dependent as usual"):never():contains("did not run under the plant")
  restored(t, p)
end)

prova.test("a dependency the plant breaks is said as such, beside the row it left unjudged", {
  covers = "docs/design/lifecycle.md#falsify-judges-only-the-selection",
  proves = "a dependency that fails under the plant is not a red for the selection: its dependent never ran, so the \
plant is not red, and the line names the dependency that failed rather than calling it vacuous",
}, function(t)
  local p = t:use(project)
  fs.write(p.pkg .. "/proofs/dep_test.lua", [[
local setup = prova.test("setup reads one", function(t)
  t:expect(dofile(prova.root .. "/value.lua")):equals(1)
end)

prova.test("the dependent holds", { depends_on = { setup } }, function(t)
  t:expect(2 + 2):equals(4)
end)
]])
  shell.run({ "git", "-c", "user.email=plant@prova.invalid", "-c", "user.name=plant", "add", "-A" }, { cwd = p.pkg, check = true })
  shell.run({ "git", "-c", "user.email=plant@prova.invalid", "-c", "user.name=plant", "commit", "-qm", "a dependency" },
    { cwd = p.pkg, check = true })
  local r = plant(p.pkg, { "--patch", p.bite, "--node", "the dependent holds" })
  t:expect(r.code, "the selection was never judged"):never():equals(0)
  t:expect(r.stdout):contains("dep_test › setup reads one, a dependency, failed under the plant")
  t:expect(r.stdout):never():contains("setup reads one survived the plant")
  restored(t, p)
end)

prova.test("a selected row that is also a dependency is still judged under a plant", {
  covers = "docs/design/lifecycle.md#falsify-judges-only-the-selection",
  proves = "selected wins over pulled in: with both the setup and its dependent named, the setup is under judgement, \
inverted, and red under the plant like any selected row, rather than run as a dependency whose failure leaves its \
dependent unjudged. Only narrow_plan's `!keep[d]` keeps the closure from marking a leaf the selection already kept",
}, function(t)
  local p = t:use(project)
  fs.write(p.pkg .. "/proofs/dep_test.lua", [[
local setup = prova.test("the named setup reads one", function(t)
  t:expect(dofile(prova.root .. "/value.lua")):equals(1)
end)

prova.test("the named dependent reads one", { depends_on = { setup } }, function(t)
  t:expect(dofile(prova.root .. "/value.lua")):equals(1)
end)
]])
  shell.run({ "git", "-c", "user.email=plant@prova.invalid", "-c", "user.name=plant", "add", "-A" }, { cwd = p.pkg, check = true })
  shell.run({ "git", "-c", "user.email=plant@prova.invalid", "-c", "user.name=plant", "commit", "-qm", "a named dependency" },
    { cwd = p.pkg, check = true })
  local r = plant(p.pkg, { "--patch", p.bite, "--node", "the named setup reads one", "--node", "the named dependent reads one" })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):matches("red on 1 of 1 run %(run%-[%w%-]+%); tree restored")
  t:expect(r.stdout, "the named setup is judged, not run as a dependency"):never():contains("a dependency, failed under the plant")
  restored(t, p)
end)
