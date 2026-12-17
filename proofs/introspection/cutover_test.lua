--- A repository that already has a harness is cut over part by part (docs/design/agent-ergonomics.md#cutover-interview):
--- `learn cutover` is the interview, and a sample harness goes through each of its stages here, by the
--- commands the page names, on a fixture repository with a `make` harness.

local COVERS = "docs/design/agent-ergonomics.md#cutover-interview"

local function learn(t, topic)
  local r = shell.run({ prova.bin, "learn", topic }, { merge_stderr = true, timeout = "30s" })
  t:expect(r.code, "learn " .. topic .. ": " .. r.stdout):equals(0)
  return r.stdout
end

prova.test("learn cutover is the interview: five stages, each with the command that checks it", {
  covers = COVERS,
}, function(t)
  local s = learn(t, "cutover")
  t:expect(s):contains("# cutover — from an existing harness to prova, one part at a time")
  t:expect_all(function()
    for _, stage in ipairs({
      { "## 1. Survey", "make -pn <target>" },
      { "## 2. Inventory", "`prova owed` now lists them all as UNPROVEN" },
      { "## 3. Scaffold beside it", "`[[specs.source]]`" },
      { "## 4. Port, part by part, running both", "shell.run({ \"make\", \"check-report\" })" },
      { "## 5. Retire", "`prova attest` is green in CI" },
    }) do
      t:expect(s, "stage"):contains(stage[1])
      t:expect(s, stage[1] .. " names how it is done"):contains(stage[2])
    end
  end)
  t:expect(learn(t, "migrate"), "an agent's word reaches it"):contains("# cutover — ")
  t:expect(learn(t, "brownfield")):contains("# cutover — ")
  t:expect(learn(t, "skill"), "the skill's loop names it"):contains("`prova learn cutover` is the interview")
end)

--- A repository with a two-part `make` harness: `check-report` asserts the report, `deploy` only runs.
local repo = prova.fixture("cutover-repo", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  fs.write(root .. "/app.sh", '#!/bin/sh\nprintf "orders: %s\\n" "$(cat "$(dirname "$0")/orders")"\n')
  shell.run({ "chmod", "+x", root .. "/app.sh" }, { check = true })
  fs.write(root .. "/orders", "3")
  fs.write(root .. "/Makefile", table.concat({
    "check-report:",
    '\t./app.sh > out.txt && grep -q "orders: 3" out.txt',
    "deploy:",
    "\t./app.sh > /dev/null",
    "",
  }, "\n"))
  return root
end)

local function prova_in(dir, args)
  local cmd = { prova.bin }
  for _, a in ipairs(args or {}) do
    cmd[#cmd + 1] = a
  end
  return shell.run(cmd, { cwd = dir, env = { PROVA_VAR_DIR = "" }, merge_stderr = true, timeout = "120s" })
end

local PROOF = [[
prova.test("the report lists every order", { covers = "docs/design/report.md#lists-orders" }, function(t)
%s  t:expect(shell.run({ "./app.sh" }).stdout):equals("orders: " .. fs.read("orders") .. "\n")
end)
]]
local BOTH = [[
  local old = shell.run({ "make", "check-report" })
  t:expect(old.code, "the old harness disagrees"):equals(0)
]]

prova.test("a sample make harness goes through every stage, the old part running until it retires", {
  covers = COVERS,
}, function(t)
  local root = t:use(repo)
  -- 1. Survey: the recipe a target runs, by the command the page names.
  local recipe = shell.run({ "make", "-pn", "check-report" }, { cwd = root })
  t:expect(recipe.stdout, "the survey reads the recipe"):contains('grep -q "orders: 3" out.txt')

  -- 2 and 3. Inventory as a claim; scaffold beside the harness, pointed at the docs.
  fs.mkdir(root .. "/docs/design")
  fs.write(root .. "/docs/design/report.md",
    "# Report\n\n<!-- claim: lists-orders -->\nThe report lists every order in the store.\n")
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml",
    '[run]\nproofs = ["proofs"]\n\n[[specs.source]]\ntype = "directory"\npath = "docs/design"\n')
  local owed = prova_in(root, { "owed" })
  t:expect(owed.stdout, "the claim is the cutover's work"):contains("UNPROVEN")
  t:expect(owed.stdout):contains("lists-orders")

  -- 4. Port, running both: one run, both verdicts.
  fs.write(root .. "/proofs/report_test.lua", string.format(PROOF, BOTH))
  local both = prova_in(root)
  t:expect(both.code, both.stdout):equals(0)
  t:expect(prova_in(root, { "attest" }).code, "the claim attests"):equals(0)
  fs.write(root .. "/orders", "2")
  local broken = prova_in(root)
  t:expect(broken.code, "a broken system turns the proof red"):equals(1)
  t:expect(broken.stdout, "and names the old part's verdict"):contains("the old harness disagrees")
  fs.write(root .. "/orders", "3")

  -- 5. Retire: the old part, and its call in the proof, in one change.
  fs.write(root .. "/Makefile", "deploy:\n\t./app.sh > /dev/null\n")
  fs.write(root .. "/proofs/report_test.lua", string.format(PROOF, ""))
  local alone = prova_in(root)
  t:expect(alone.code, alone.stdout):equals(0)
  local attest = prova_in(root, { "attest" })
  t:expect(attest.code, "still attested once the old part is gone\n" .. attest.stdout):equals(0)
  t:expect(prova_in(root, { "owed" }).stdout):never():contains("UNPROVEN")
end)
