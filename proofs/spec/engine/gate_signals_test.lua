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

prova.test("the JUnit report writes an infra failure as <error>, typed by its kind, and an assertion as <failure>", {
  covers = "docs/design/gate-signals.md#infra-is-junit-error",
}, function(t)
  local root = project(t, INFRA .. RED)
  local junit_path = root .. "/report.xml"
  local e = {}
  for k, v in pairs(QUIET) do e[k] = v end
  local r = shell.run({ prova.bin, "--junit", junit_path }, { cwd = root, env = e, merge_stderr = true, timeout = "120s" })
  t:expect(r.code, r.stdout):equals(1)
  local xml = fs.read(junit_path)
  t:expect(xml, "the suite counts each"):contains('failures="1" errors="1"')
  t:expect(xml, "its headline in the attribute"):contains('<error message="infra: docker hub refused the pull" type="infra">')
  t:expect(xml, "the assertion stays a failure"):contains("<failure")
  -- Read back the reader's way: prova's own JUnit reader sees the environment's, not a failure, and not a red
  -- error either. A nested run's infra stays infra in the outer run's record, its kind kept.
  local report = junit.load(junit_path)
  t:expect(report.infra, "the inner run's infra reads back as infra"):equals(1)
  t:expect(report.errors, "never a plain error"):equals(0)
  t:expect(report.failed):equals(1)
  for _, c in ipairs(report.cases) do
    if c.outcome == "infra" then
      t:expect(c.name):equals("host broke")
      t:expect(c.kind, "its kind kept"):equals("infra")
    end
  end
end)

prova.test("the JUnit report gives each case its own ctx:log lines as <system-out>, a hung one too, and a silent pass stays bare", {
  covers = "docs/design/gate-signals.md#junit-system-out",
}, function(t)
  local root = project(t, [[
prova.test("talks", function(t) t:log("seeded 3 rows") t:log("a < b & c") t:expect(1):equals(1) end)
prova.test("quiet", function(t) t:expect(1):equals(1) end)
prova.test("breaks", function(t) t:log("asked the api for /orders") t:expect(1):equals(2) end)
prova.test("hangs", { timeout = "300ms" }, function(t) t:log("waiting on the queue") prova.sleep(5000) end)
]])
  local junit_path = root .. "/report.xml"
  local e = {}
  for k, v in pairs(QUIET) do e[k] = v end
  local r = shell.run({ prova.bin, "--junit", junit_path }, { cwd = root, env = e, merge_stderr = true, timeout = "120s" })
  t:expect(r.code, r.stdout):equals(1)
  local xml = fs.read(junit_path)
  t:expect(xml, "a test its bound stopped keeps what it said"):contains("<system-out>waiting on the queue</system-out>")
  t:expect(xml, "a pass's lines, in order, escaped"):contains("<system-out>seeded 3 rows\na &lt; b &amp; c</system-out>")
  t:expect(xml, "a silent pass self-closes"):matches('name="quiet"[^>]*/>')
  t:expect(xml, "each case holds only its own"):never():matches('name="quiet"[^\n]*\n%s*<system%-out>')
  -- Read back the reader's way: a failed case's captured text carries its own log beside the failure.
  local report = junit.load(junit_path)
  for _, c in ipairs(report.cases) do
    if c.name == "breaks" then
      t:expect(c.outcome):equals("failed")
      t:expect(c.output or "", "its log, read back"):contains("asked the api for /orders")
      t:expect(c.output or "", "and nobody else's"):never():contains("seeded 3 rows")
    end
  end
end)

prova.test("a test's ctx:log lines are redacted in the JSON stream and the JUnit, and bounded at each end", {
  covers = "docs/design/gate-signals.md#junit-system-out",
}, function(t)
  local root = project(t, [[
prova.test("leaks", function(t) t:log("curl -H token:s3cr3t-proof-value-9f2 /api") t:expect(1):equals(1) end)
prova.test("chatty", function(t)
  for i = 1, 250 do t:log("line " .. i) end
  t:log(string.rep("x", 2500))
  t:expect(1):equals(1)
end)
]])
  local junit_path = root .. "/report.xml"
  local e = { DEMO_API_TOKEN = "s3cr3t-proof-value-9f2" }
  for k, v in pairs(QUIET) do e[k] = v end
  local r = shell.run({ prova.bin, "--json", "--junit", junit_path }, { cwd = root, env = e, timeout = "120s" })
  t:expect(r.code, r.stderr):equals(0)
  local xml = fs.read(junit_path)
  t:expect(r.stdout, "the JSON stream carries the log event"):contains('"type":"log"')
  t:expect(r.stdout, "never the secret"):never():contains("s3cr3t-proof-value-9f2")
  t:expect(xml, "nor the JUnit"):never():contains("s3cr3t-proof-value-9f2")
  t:expect(xml, "the first lines kept"):contains("<system-out>line 1\nline 2\n")
  t:expect(xml, "the gap said"):contains("line 100\n… 51 lines left out\nline 152\n")
  t:expect(xml, "the last kept"):contains("line 250\nxx")
  t:expect(xml, "a long line cut"):contains("… (cut at 2000 characters)</system-out>")
  t:expect(xml, "never the line whole"):never():contains(string.rep("x", 2001))
end)

prova.test("a control character in a log line or a message leaves the JUnit readable, shown as its control picture", {
  covers = "docs/design/gate-signals.md#junit-system-out",
}, function(t)
  local root = project(t, [[
prova.test("coloured", function(t) t:log("\27[31mred\27[0m and a bell\7") t:expect(1):equals(1) end)
prova.test("coloured red", function(t) error("\27[31mboom\27[0m") end)
]])
  local junit_path = root .. "/report.xml"
  local e = {}
  for k, v in pairs(QUIET) do e[k] = v end
  local r = shell.run({ prova.bin, "--junit", junit_path }, { cwd = root, env = e, merge_stderr = true, timeout = "120s" })
  t:expect(r.code, r.stdout):equals(1)
  local xml = fs.read(junit_path)
  t:expect(xml, "the log line, its ESC and BEL shown"):contains("<system-out>␛[31mred␛[0m and a bell␇</system-out>")
  t:expect(xml, "never a raw ESC"):never():contains("\27")
  -- Read back the reader's way: the whole report opens, every case in it.
  local ok, report = pcall(junit.load, junit_path)
  t:expect(ok, tostring(report)):equals(true)
  t:expect(report.total):equals(2)
  t:expect(report.passed):equals(1)
  t:expect(report.failed):equals(1)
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

prova.test("an unsigned JWT a failing proof printed is masked like a signed one", {
  covers = "docs/design/gate-signals.md#artifacts-are-redacted",
}, function(t)
  -- alg none: header {"alg":"none"}, claims {"sub":"deploy-bot"}, and an empty signature.
  local unsigned = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJkZXBsb3ktYm90In0."
  local root = project(t, string.format([[
prova.test("leaks", function(t) t:expect("token %s here"):equals("x") end)
]], unsigned))
  local junit = root .. "/out.xml"
  local r = shell.run({ prova.bin, "--junit", junit }, { cwd = root, timeout = "120s", merge_stderr = true,
    env = { GITHUB_EVENT_NAME = "", GITHUB_SHA = "" } })
  t:expect(r.code, r.stdout):equals(1)
  for _, path in ipairs({ root .. "/.prova/var/last-run.json", junit }) do
    local text = fs.read(path)
    t:expect(text, path):never():contains("eyJzdWIiOiJkZXBsb3ktYm90In0")
    t:expect(text, path):contains("[redacted:jwt]")
  end
end)

prova.test("redaction spares what a record is joined on, and the record still resumes", {
  requires = { "git" },
  covers = "docs/design/gate-signals.md#artifacts-are-redacted",
}, function(t)
  local root = t:tempdir()
  local pkg, counts = root .. "/pkg", root .. "/counts"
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
prova.test("red once", function(t)
  t:expect(bump("red") >= 2, "red on its first run, in " .. %q):is_true()
end)
]], counts, pkg))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  -- One secret-named value is a path the failure quotes (masked); one is the node prefix (spared).
  local env = { PROVA_VAR_DIR = "", SIGNING_KEY_PATH = pkg, BUILD_KEY_NAME = "widget_test",
    GITHUB_EVENT_NAME = "", GITHUB_SHA = "" }
  local first = shell.run({ prova.bin }, { cwd = pkg, env = env, merge_stderr = true, timeout = "120s" })
  t:expect(first.code, first.stdout):equals(1)
  t:expect(fs.read(pkg .. "/.prova/var/last-run.json"), "the path was masked"):contains("[redacted:SIGNING_KEY_PATH]")
  local rec = record(pkg)
  t:expect(rec.executed["widget_test › steady one"], "a node path is spared:\n" .. fs.read(pkg .. "/.prova/var/last-run.json")):equals("passed")
  t:expect(rec.failures["widget_test › red once"], "and so is a failure's key"):never():is_nil()

  local r = shell.run({ prova.bin, "--resume" }, { cwd = pkg, env = env, merge_stderr = true, timeout = "120s" })
  t:expect(r.stdout, "the masked record resumes, carrying the passes"):contains("2 reused (same tree)")
  local one = fs.read(counts .. "/one")
  t:expect(one, "a carried proof did not run again"):equals("1")
end)

prova.test("in jj, a clean working copy names its parent, the commit a remote can hold", {
  requires = { "jj" },
  covers = "docs/design/gate-signals.md#record-commit",
}, function(t)
  local root = project(t, GREEN)
  local jj = function(...)
    return shell.run({ "jj", ... }, { cwd = root, check = true, timeout = "60s",
      env = { JJ_USER = "p", JJ_EMAIL = "p@example.invalid", JJ_CONFIG = root .. "/.jjconfig.toml" } }).stdout
  end
  fs.write(root .. "/.jjconfig.toml", "")
  fs.write(root .. "/.gitignore", ".prova/var/\n.jjconfig.toml\n")
  jj("git", "init")
  jj("commit", "-m", "init")
  local parent = jj("log", "-r", "@-", "--no-graph", "--color", "never", "-T", "commit_id"):gsub("%s+$", "")
  local at = jj("log", "-r", "@", "--no-graph", "--color", "never", "-T", "commit_id"):gsub("%s+$", "")

  local r = run(root, { JJ_CONFIG = root .. "/.jjconfig.toml" })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(record(root).commit, "the clean @'s parent"):equals(parent)
  t:expect(record(root).commit, "never the empty @ on top"):never():equals(at)
end)

local FULL_DISK = "docs/design/gate-signals.md#a-full-disk-is-the-hosts"
local FULL = 'prova.test("full", function(t) error("write /x/log: No space left on device (os error 28)") end)\n'

prova.test("a failure that says the disk was full is the host's, named disk-full, with the room said", {
  covers = FULL_DISK,
}, function(t)
  local root = project(t, FULL .. GREEN)
  local r = run(root)
  t:expect(r.code, r.stdout):equals(2)
  local f = record(root).failures["a_test › full"]
  t:expect(f.cause, f.message):equals("infra")
  t:expect(f.infra_kind, f.message):equals("disk-full")
  local first = f.message:match("^[^\n]*")
  t:expect(first, "the system's own words"):contains("No space left on device (os error 28)")
  t:expect(first, "the room on the temporary directory's volume"):matches("the temporary directory .- has %d+%.%d GiB free of %d+%.%d GiB")
  t:expect(first, "and on the working directory's"):matches("the working directory .- has %d+%.%d GiB free of %d+%.%d GiB")
end)

prova.test("a full disk never excuses the failure beside it, nor one that only logs the words", {
  covers = FULL_DISK,
}, function(t)
  t:expect(run(project(t, FULL .. RED)).code, "a real red beside it"):equals(1)
  local logged = 'prova.test("logs", function(t) t:log("No space left on device"); t:expect(1):equals(2) end)\n'
  local root = project(t, logged)
  local r = run(root)
  t:expect(r.code, r.stdout):equals(1)
  t:expect(record(root).failures["a_test › logs"].infra_kind):is_nil()
end)

--- A proof that adopts one JUnit account of `cases`, run under the subject.
local function adopting(t, cases)
  local root = project(t, 'prova.test("adopts", function(t) junit.verify(t, { results = prova.root .. "/r.xml" }) end)\n')
  fs.write(root .. "/r.xml", '<testsuites><testsuite name="s">' .. cases .. "</testsuite></testsuites>")
  local r = run(root)
  return r, record(root).failures["a_test › adopts"]
end

prova.test("a deputed case that says the disk was full is the host's too, unless a try of it or a case beside it wasn't", {
  covers = FULL_DISK,
}, function(t)
  local words = "called `Result::unwrap()` on an `Err` value: Os { code: 28, kind: StorageFull, message: &quot;No space left on device&quot; }"
  local function case(name, children) return '<testcase name="' .. name .. '" classname="s">' .. children .. "</testcase>" end
  local full = '<failure message="' .. words .. '"/>'
  local r, f = adopting(t, case("writes", full))
  t:expect(r.code, r.stdout):equals(2)
  t:expect(f.infra_kind, f.message):equals("disk-full")
  t:expect(f.message, "names the case"):contains("s#writes")

  for what, cases in pairs({
    ["a red case beside it"] = case("writes", full) .. case("wrong", '<failure message="left: 1, right: 2"/>'),
    ["a try that failed otherwise"] = case("writes", full .. '<rerunFailure message="left: 1, right: 2"/>'),
    ["the words in its output alone"] = case("writes", '<failure message="left: 1, right: 2"/><system-out>No space left on device</system-out>'),
  }) do
    local red, why = adopting(t, cases)
    t:expect(red.code, what .. ":\n" .. red.stdout):equals(1)
    t:expect(why.infra_kind, what):is_nil()
    t:expect(why.message, what .. ": the red's own words"):contains("left: 1, right: 2")
  end
  local both = adopting(t, case("writes", full .. '<rerunFailure message="No space left on device (os error 28)"/>'))
  t:expect(both.code, "every try met it:\n" .. both.stdout):equals(2)

  -- A case that never ran beside one that met a full disk: the host's both, and no one kind claims the other.
  local _, mixed = adopting(t, case("writes", full) .. case("gone", '<error type="execution failure" message="no such file"/>'))
  t:expect(mixed.infra_kind, mixed.message):equals("never-ran")
end)

prova.test("learn secrets says what is masked, where, since when, and what a package still owes", {
  covers = "docs/design/gate-signals.md#masking-is-taught",
}, function(t)
  local r = shell.run({ prova.bin, "learn", "secrets" }, { merge_stderr = true })
  t:expect(r.code, r.stdout):equals(0)
  for _, said in ipairs({ "[redacted:", "0.30.25", "run record", "JUnit", "attachments", "unsigned",
    "the console", "Masking is per write", "argv", "::add-mask::" }) do
    t:expect(r.stdout:lower(), said):contains(said:lower())
  end
  t:expect(shell.run({ prova.bin, "learn", "masking" }, { merge_stderr = true }).stdout, "an alias resolves")
    :contains("what prova masks")
end)
