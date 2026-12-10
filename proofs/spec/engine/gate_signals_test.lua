--- What a gate reads from a run without opening its log (p6m's Secureframe CM-03 policy, Two
--- m/12): the exit code says whose a red is, and the record names the commit it was for.

--- Every GitHub variable a CI host sets, blanked, so a case decides its own.
local QUIET = { GITHUB_EVENT_NAME = "", GITHUB_EVENT_PATH = "", GITHUB_SHA = "" }

local function project(t, body)
  local root = t:tempdir()
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/a_test.lua", body)
  return root
end

local function run(root, env)
  local e = {}
  for k, v in pairs(QUIET) do e[k] = v end
  for k, v in pairs(env or {}) do e[k] = v end
  return shell.run({ prova.bin }, { cwd = root, env = e, merge_stderr = true, timeout = "120s" })
end

local function record(root)
  return json.decode(fs.read(root .. "/.prova/var/last-run.json"))
end

local INFRA = 'prova.test("host broke", function(t) prova.infra("docker hub refused the pull") end)\n'
local GREEN = 'prova.test("fine", function(t) t:expect(1):equals(1) end)\n'
local RED = 'prova.test("wrong", function(t) t:expect(1):equals(2) end)\n'

prova.test("a run whose every failure is infra exits 2 and says rerun, naming each cause", {
  covers = "docs/design/gate-signals.md#infra-only-exit",
}, function(t)
  local r = run(project(t, INFRA .. GREEN))
  t:expect(r.code, r.stdout):equals(2)
  t:expect(r.stdout):contains("infra: rerun")
  t:expect(r.stdout, "the cause, by its own words"):contains("a_test › host broke: docker hub refused the pull")
end)

prova.test("infra beside a real red is red: exit 1, and no rerun advice", {
  covers = "docs/design/gate-signals.md#infra-only-exit",
}, function(t)
  local r = run(project(t, INFRA .. RED))
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):never():contains("infra: rerun")
  local plain = run(project(t, RED))
  t:expect(plain.code, "a plain red is still 1"):equals(1)
  t:expect(run(project(t, GREEN)).code, "and green is 0"):equals(0)
end)

prova.test("the record names the commit: a pull request's head, else GITHUB_SHA", {
  covers = "docs/design/gate-signals.md#record-commit",
}, function(t)
  local root = project(t, GREEN)
  local head, merge = string.rep("a", 40), string.rep("b", 40)
  fs.write(root .. "/event.json", json.encode({ pull_request = { head = { sha = head } } }))

  run(root, { GITHUB_EVENT_NAME = "pull_request", GITHUB_EVENT_PATH = root .. "/event.json", GITHUB_SHA = merge })
  t:expect(record(root).commit, "the PR head, not the merge commit"):equals(head)

  run(root, { GITHUB_EVENT_NAME = "push", GITHUB_SHA = merge })
  t:expect(record(root).commit, "a push names GITHUB_SHA"):equals(merge)

  run(root, { GITHUB_EVENT_NAME = "pull_request", GITHUB_EVENT_PATH = root .. "/missing.json", GITHUB_SHA = merge })
  t:expect(record(root).commit, "an unreadable event falls back to GITHUB_SHA"):equals(merge)
end)

prova.test("outside CI the record names a clean checkout's commit, and no commit for a dirty one", {
  requires = { "git" },
  covers = "docs/design/gate-signals.md#record-commit",
}, function(t)
  local root = project(t, GREEN)
  local git = function(...)
    return shell.run({ "git", ... }, { cwd = root, check = true, timeout = "30s",
      env = { GIT_CONFIG_NOSYSTEM = "1", GIT_AUTHOR_NAME = "p", GIT_AUTHOR_EMAIL = "p@example.invalid",
              GIT_COMMITTER_NAME = "p", GIT_COMMITTER_EMAIL = "p@example.invalid" } }).stdout
  end
  fs.write(root .. "/.gitignore", ".prova/var/\n")
  git("init", "-q")
  git("add", "-A")
  git("commit", "-q", "-m", "init")
  local head = git("rev-parse", "HEAD"):gsub("%s+$", "")

  local r = run(root)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(record(root).commit, "a clean checkout's HEAD"):equals(head)

  fs.write(root .. "/proofs/b_test.lua", GREEN:gsub("fine", "also fine"))
  run(root)
  t:expect(record(root).commit, "uncommitted bytes: no commit holds them"):is_nil()
end)

prova.test("a secret a failing proof printed is masked in the record and the JUnit report", {
  covers = "docs/design/gate-signals.md#artifacts-are-redacted",
}, function(t)
  local secret = "s3cret-value-for-the-deploy"
  local gh = "ghp_" .. string.rep("Ab1", 12)
  local root = project(t, string.format([[
prova.test("leaks", function(t) t:expect(os.getenv("DEPLOY_TOKEN") .. " %s " .. os.getenv("REGION_NAME")):equals("x") end)
]], gh))
  local junit = root .. "/out.xml"
  local r = shell.run({ prova.bin, "--junit", junit }, { cwd = root, timeout = "120s", merge_stderr = true,
    env = { DEPLOY_TOKEN = secret, REGION_NAME = "us-east-1-long", GITHUB_EVENT_NAME = "", GITHUB_SHA = "" } })
  t:expect(r.code, r.stdout):equals(1)
  for _, path in ipairs({ root .. "/.prova/var/last-run.json", junit }) do
    local text = fs.read(path)
    t:expect(text, path):never():contains(secret)
    t:expect(text, path):never():contains(gh)
    t:expect(text, path .. ": masked by its name"):contains("[redacted:DEPLOY_TOKEN]")
    t:expect(text, path .. ": masked by its shape"):contains("[redacted:github-token]")
    t:expect(text, path .. ": a value no secret name holds stays"):contains("us-east-1-long")
  end
  t:expect(record(root).failures["a_test › leaks"].line, "the record still parses"):equals(1)
end)
