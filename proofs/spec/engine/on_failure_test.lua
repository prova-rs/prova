--- On-failure diagnostics (docs/design/on-failure.md): `ctx:on_failure(fn)` runs for a failing test before its
--- teardown, with that test's own context, and `t:attach(name, text | { path = p })` copies what it hands into the
--- run's attachment directory, named in the JUnit, the record and the console.

local QUIET = { GITHUB_EVENT_NAME = "", GITHUB_EVENT_PATH = "", GITHUB_SHA = "", GITHUB_STEP_SUMMARY = "" }

local function project(t, body)
  local root = t:tempdir()
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/a_test.lua", body)
  return root
end

local function run(root, args)
  local argv = { prova.bin, "--junit", root .. "/report.xml" }
  for _, a in ipairs(args or {}) do argv[#argv + 1] = a end
  return shell.run(argv, { cwd = root, env = QUIET, merge_stderr = true, timeout = "120s" })
end

local function failure(root, leaf)
  local record = json.decode(fs.read(root .. "/.prova/var/last-run.json"))
  for key, f in pairs(record.failures or {}) do
    local tail = " › " .. leaf
    if key == leaf or key:sub(-#tail) == tail then return f end
  end
end

prova.test("t:attach copies text and a file at once, and the JUnit, the record and the console name the copies", {
  covers = "docs/design/on-failure.md#attach",
}, function(t)
  local root = project(t, [[
prova.test("breaks", function(t)
  local src = t:tempdir() .. "/pod.log"
  fs.write(src, "pod restarted 3 times")
  t:attach("events", "Warning BackOff api-7f")
  local kept = t:attach("pod log", { path = src })
  fs.remove_all(src)
  t:log("kept at " .. kept)
  t:expect(1):equals(2)
end)
]])
  local r = run(root)
  t:expect(r.code, r.stdout):equals(1)
  local f = failure(root, "breaks")
  t:expect(f, "a record row for the failure"):never():equals(nil)
  t:expect(#f.attachments, "both named in the record"):equals(2)
  t:expect(f.attachments[1].name):equals("events")
  t:expect(fs.read(f.attachments[1].file), "the text, kept"):equals("Warning BackOff api-7f")
  t:expect(f.attachments[2].name):equals("pod log")
  t:expect(fs.read(f.attachments[2].file), "the file, copied before its source was removed"):equals("pod restarted 3 times")
  local record = json.decode(fs.read(root .. "/.prova/var/last-run.json"))
  t:expect(f.attachments[2].file, "under the record's own run"):contains("/.prova/var/attachments/" .. record.run_id .. "/")
  t:expect(f.message, "the test's own failure, reached after its attachments"):contains("expected")
  local xml = fs.read(root .. "/report.xml")
  t:expect(xml, "JUnit names the copy as Jenkins reads it"):contains("[[ATTACHMENT|" .. f.attachments[1].file .. "]]")
  t:expect(r.stdout, "the console says it under the failure"):contains("attached: pod log → " .. f.attachments[2].file)
end)

prova.test("a fixture's ctx:on_failure runs for a failing test, before its teardown, and never for a passing one", {
  covers = "docs/design/on-failure.md#on-failure",
}, function(t)
  local root = project(t, [[
local cluster = prova.fixture("cluster", Scope.Test, function(ctx)
  local events = ctx:tempdir() .. "/events.txt"
  fs.write(events, "FailedScheduling: 0/1 nodes available")
  ctx:defer(function() fs.remove_all(events) end)
  ctx:on_failure(function(t)
    t:attach("events", { path = events })
    t:log("diagnosed")
  end)
  return { events = events }
end)
prova.test("red", function(t) t:use(cluster) t:expect("Pending"):equals("Running") end)
prova.test("green", function(t) t:use(cluster) t:expect(1):equals(1) end)
]])
  local r = run(root)
  t:expect(r.code, r.stdout):equals(1)
  local f = failure(root, "red")
  t:expect(#(f.attachments or {}), "the failing test got the fixture's diagnostics"):equals(1)
  t:expect(fs.read(f.attachments[1].file), "read before the teardown removed it"):equals("FailedScheduling: 0/1 nodes available")
  local xml = fs.read(root .. "/report.xml")
  t:expect(xml, "the handler's log line on the failing case"):contains("<system-out>diagnosed\n")
  t:expect(xml, "the passing case untouched"):matches('name="green"[^>]*/>')
end)

prova.test("a file's handler answers each failing test in it, and a handler that raises is said, the verdict unchanged", {
  covers = "docs/design/on-failure.md#on-failure",
}, function(t)
  local root = project(t, [[
local probe = prova.fixture("probe", Scope.File, function(ctx)
  ctx:on_failure(function(t) t:attach("which", "the file's probe") end)
  ctx:on_failure(function(t) error("kubectl not found") end)
  return {}
end)
prova.test("one", function(t) t:use(probe) t:expect(1):equals(2) end)
prova.test("two", function(t) t:use(probe) t:expect(1):equals(2) end)
]])
  local r = run(root)
  t:expect(r.code, r.stdout):equals(1)
  for _, leaf in ipairs({ "one", "two" }) do
    local f = failure(root, leaf)
    t:expect(#(f.attachments or {}), leaf):equals(1)
    t:expect(f.message, "still the assertion's failure"):contains("expected")
  end
  local xml = fs.read(root .. "/report.xml")
  t:expect(xml, "the raise said on the test"):contains("ctx:on_failure handler 2 raised:")
  t:expect(xml, "with its words"):contains("kubectl not found")
end)

prova.test("a test its bound stopped still runs its handlers, and a flow's handler answers its failing step", {
  covers = "docs/design/on-failure.md#on-failure",
}, function(t)
  local root = project(t, [[
prova.test("hangs", { timeout = "300ms" }, function(t)
  t:on_failure(function(t) t:attach("where", "stuck waiting on the queue") end)
  prova.sleep(5000)
end)
local session = prova.fixture("session", Scope.Flow, function(ctx)
  ctx:on_failure(function(t) t:attach("session", "token expired") end)
  return {}
end)
prova.flow("checkout", function(f)
  f:step("login", function(t) t:use(session) t:expect(1):equals(1) end)
  f:step("pay", function(t) t:use(session) t:expect(1):equals(2) end)
end)
]])
  local r = run(root)
  t:expect(r.code, r.stdout):equals(1)
  local hung = failure(root, "hangs")
  t:expect(#(hung.attachments or {}), "the hung test's diagnostics"):equals(1)
  t:expect(fs.read(hung.attachments[1].file)):equals("stuck waiting on the queue")
  local pay = failure(root, "pay")
  t:expect(#(pay.attachments or {}), "the failing step's"):equals(1)
  t:expect(fs.read(pay.attachments[1].file)):equals("token expired")
end)

prova.test("a failure's handlers share a fresh bound outside the test's own, and one still running when it ends is cut off and said", {
  covers = "docs/design/on-failure.md#on-failure",
}, function(t)
  local root = project(t, [[
prova.test("late failure", { timeout = "1500ms" }, function(t)
  t:on_failure(function(t) prova.sleep(800) t:attach("late", "explained after the test's bound") end)
  prova.sleep(1200)
  t:expect(1):equals(2)
end)
prova.test("slow diagnosis", function(t)
  t:on_failure(function(t) prova.sleep(20000) end)
  t:on_failure(function(t) t:attach("never", "the budget was spent") end)
  t:expect(1):equals(2)
end)
]])
  local e = { PROVA_PROOF_ON_FAILURE_BOUND_MS = "1500" }
  for k, v in pairs(QUIET) do e[k] = v end
  local r = shell.run({ prova.bin, "--junit", root .. "/report.xml" }, { cwd = root, env = e, merge_stderr = true, timeout = "120s" })
  t:expect(r.code, r.stdout):equals(1)
  local late = failure(root, "late failure")
  t:expect(#(late.attachments or {}), "a failure near its bound still has the whole budget"):equals(1)
  local f = failure(root, "slow diagnosis")
  t:expect(f.message, "still the assertion's failure"):contains("expected")
  t:expect(#(f.attachments or {}), "the second handler had nothing left"):equals(0)
  local xml = fs.read(root .. "/report.xml")
  t:expect(xml, "the first, cut off"):contains("ctx:on_failure handler 1 cut off: this failure&apos;s 1.5s")
  t:expect(xml, "the second, cut off too"):contains("ctx:on_failure handler 2 cut off")
  t:expect(r.stdout, "the run ended well inside the handler's 20 s"):never():matches("in [0-9][0-9]%.[0-9]+s")
end)

prova.test("an attachment's text is redacted before it is written, and a name a test already attached is refused by name", {
  covers = "docs/design/on-failure.md#attach",
}, function(t)
  local root = project(t, [[
prova.test("describes", function(t)
  t:attach("describe", "env: DEMO_API_TOKEN=s3cr3t-proof-value-9f2")
  local ok, err = pcall(function() t:attach("describe", "again") end)
  t:log(ok and "second attach accepted" or tostring(err))
  t:expect(1):equals(2)
end)
]])
  local e = { DEMO_API_TOKEN = "s3cr3t-proof-value-9f2" }
  for k, v in pairs(QUIET) do e[k] = v end
  local r = shell.run({ prova.bin, "--junit", root .. "/report.xml" }, { cwd = root, env = e, merge_stderr = true, timeout = "120s" })
  t:expect(r.code, r.stdout):equals(1)
  local f = failure(root, "describes")
  t:expect(#f.attachments, "only the first kept"):equals(1)
  local kept = fs.read(f.attachments[1].file)
  t:expect(kept, "the secret masked in the file"):never():contains("s3cr3t-proof-value-9f2")
  t:expect(kept, "the rest kept"):contains("env: DEMO_API_TOKEN=")
  t:expect(fs.read(root .. "/report.xml"), "the second refused by name"):contains("already attached &quot;describe&quot;")
end)

prova.test("a run's attachments go when its record does: a green run's are swept by the next run", {
  covers = "docs/design/on-failure.md#attach",
}, function(t)
  local root = project(t, [[
prova.test("notes", function(t) t:attach("note", "kept while this run is the last") t:expect(1):equals(1) end)
]])
  t:expect(run(root).code):equals(0)
  local first = json.decode(fs.read(root .. "/.prova/var/last-run.json")).run_id
  local dir = root .. "/.prova/var/attachments/" .. first
  t:expect(fs.exists(dir), "the last run's attachments are there"):equals(true)
  t:expect(run(root).code):equals(0)
  t:expect(fs.exists(dir), "gone with its record, once a later run replaced it"):equals(false)
end)

prova.test("a stray byte, or a cut inside a character, never turns an attachment's redaction off", {
  covers = "docs/design/on-failure.md#attach",
}, function(t)
  local root = project(t, [[
prova.test("leaks", function(t)
  t:attach("stray", "\xff env: DEMO_API_TOKEN=s3cr3t-proof-value-9f2")
  t:attach("big", ("\xc3\xa9"):rep(5 * 1024 * 1024 + 1) .. "x\nenv: DEMO_API_TOKEN=s3cr3t-proof-value-9f2\n")
  t:expect(1):equals(2)
end)
]])
  local e = { DEMO_API_TOKEN = "s3cr3t-proof-value-9f2" }
  for k, v in pairs(QUIET) do e[k] = v end
  local r = shell.run({ prova.bin }, { cwd = root, env = e, merge_stderr = true, timeout = "120s" })
  t:expect(r.code, r.stdout):equals(1)
  local f = failure(root, "leaks")
  t:expect(#f.attachments, r.stdout):equals(2)
  t:expect(fs.read(f.attachments[1].file), "beside a stray byte"):never():contains("s3cr3t-proof-value-9f2")
  local big = fs.read(f.attachments[2].file)
  t:expect(big, "after a cut inside a character"):never():contains("s3cr3t-proof-value-9f2")
  t:expect(big:sub(1, 20), "from the first whole line"):equals("env: DEMO_API_TOKEN=")
end)

prova.test("a run still going keeps its attachments through another run's record write", {
  covers = "docs/design/on-failure.md#attach",
}, function(t)
  local root = project(t, [[
prova.test("quick", function(t) t:expect(1):equals(1) end)
]])
  t:expect(run(root).code):equals(0)
  local node = json.decode(fs.read(root .. "/.prova/var/last-run.json")).run_id:match("^run%-%d+%-(.+)%-%d+$")
  local base = root .. "/.prova/var/attachments/"
  -- pid 1 is always running; 99999999 never is.
  local live, ended = base .. "run-1-" .. node .. "-1", base .. "run-1-" .. node .. "-99999999"
  fs.mkdir(live)
  fs.mkdir(ended)
  t:expect(run(root).code):equals(0)
  t:expect(fs.exists(live), "a live run's attachments survive"):equals(true)
  t:expect(fs.exists(ended), "an ended run with no record is swept"):equals(false)
end)

prova.test("attachments follow the state directory PROVA_VAR_DIR moves", {
  covers = "docs/design/on-failure.md#attach",
}, function(t)
  local root = project(t, [[
prova.test("moved", function(t) t:attach("note", "under the moved state") t:expect(1):equals(2) end)
]])
  local var = t:tempdir()
  local e = { PROVA_VAR_DIR = var }
  for k, v in pairs(QUIET) do e[k] = v end
  local r = shell.run({ prova.bin }, { cwd = root, env = e, merge_stderr = true, timeout = "120s" })
  t:expect(r.code, r.stdout):equals(1)
  local file = r.stdout:match("attached: note → (%S+)")
  t:expect(file, r.stdout):never():equals(nil)
  t:expect(file:sub(1, #var), "under PROVA_VAR_DIR"):equals(var)
  t:expect(fs.read(file)):equals("under the moved state")
  t:expect(fs.exists(root .. "/.prova/var/attachments"), "nothing under the package's own .prova/var"):equals(false)
end)
