--- `require("prova.github")`: the reminder builders read the world they claim to. Each proof
--- declares a reminder in a child package that points GITHUB_API_URL at a mocked GitHub, runs it,
--- and reads `prova reminders`, the way an adopter does. Hermetic: no request leaves the host, and
--- the host's own GitHub token never reaches the child.

local function child(t, mock, body, env)
  local proj = t:tempdir() .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/watch_test.lua",
    'local github = require("prova.github")\nprova.test("holds", function(t) t:expect(1):equals(1) end)\n' .. body)
  local prefix = "env -u GITHUB_TOKEN -u GH_TOKEN GITHUB_API_URL=" .. mock.url .. " " .. (env or "")
  t:expect(shell.run(prefix .. prova.bin, { cwd = proj, merge_stderr = true }).code):equals(0)
  return shell.run(prefix .. prova.bin .. " reminders", { cwd = proj, merge_stderr = true })
end

local function remind(when)
  return 'prova.remind("upstream", { when = ' .. when .. ' }, "take the workaround out")\n'
end

-- A GitHub where o/r#8 is in `issue` state, closed by commit `sha` (or none), and the latest
-- release v2.0.0's tag holds that commit when `contained`.
local function gh(t, issue, sha, contained)
  local m = http.mock(t)
  m:on{ method = "GET", path = "/repos/o/r/issues/8" }:reply{ status = 200, json = issue }
  m:on{ method = "GET", path = "/repos/o/r/issues/8/events" }:reply{ status = 200, json = {
    { event = "labeled" },
    { event = "closed", commit_id = sha or json.null },
  } }
  m:on{ method = "GET", path = "/repos/o/r/releases/latest" }:reply{ status = 200, json = { tag_name = "v2.0.0" } }
  m:on{ method = "GET", path = "/repos/o/r/compare/v2.0.0...abc123" }:reply{
    status = 200, json = { status = contained and "behind" or "ahead" } }
  return m
end

local CLOSED = { state = "closed", state_reason = "completed" }

prova.test("fixed watches an open issue", function(t)
  local r = child(t, gh(t, { state = "open" }), remind('github.fixed("o/r#8")'))
  t:expect(r.stdout):contains("WATCHING")
end)

prova.test("fixed is due once the latest release's tag contains the closing commit", {
  proves = "the fix is placed in a release by its commit, not by comparing dates",
}, function(t)
  local r = child(t, gh(t, CLOSED, "abc123", true), remind('github.fixed("o/r#8")'))
  t:expect(r.stdout):contains("o/r#8 is fixed in v2.0.0")
  t:expect(r.stdout):contains("take the workaround out")
end)

prova.test("fixed keeps watching a closed issue no release carries yet", {
  proves = "closed is merged, not usable: a fix pushed after the latest tag is not yet released",
}, function(t)
  local r = child(t, gh(t, CLOSED, "abc123", false), remind('github.fixed("o/r#8")'))
  t:expect(r.stdout):contains("WATCHING")
end)

prova.test("fixed says so when an issue is closed as not planned, or with no commit", function(t)
  local r = child(t, gh(t, { state = "closed", state_reason = "not_planned" }), remind('github.fixed("o/r#8")'))
  t:expect(r.stdout):contains("o/r#8 was closed as not planned")
  r = child(t, gh(t, CLOSED, nil), remind('github.fixed("o/r#8")'))
  t:expect(r.stdout):contains("closed with no commit")
end)

prova.test("closed is due on close, and merged on a merged pull request", function(t)
  local m = gh(t, CLOSED)
  m:on{ method = "GET", path = "/repos/o/r/pulls/9" }:reply{ status = 200, json = { merged_at = "2026-12-09T00:00:00Z" } }
  local r = child(t, m, remind('github.closed("o/r#8")') ..
    'prova.remind("pr", { when = github.merged("o/r#9") }, "rebase onto it")\n')
  t:expect(r.stdout):contains("o/r#8 closed (completed)")
  t:expect(r.stdout):contains("o/r#9 merged")
end)

prova.test("released_after compares by semver, and reads a pin through a function", function(t)
  local r = child(t, gh(t, CLOSED), remind('github.released_after("o/r", "v1.9.3")'))
  t:expect(r.stdout):contains("v2.0.0 is out (you have v1.9.3)")
  r = child(t, gh(t, CLOSED), remind('github.released_after("o/r", function() return "2.0" end)'))
  t:expect(r.stdout, "2.0 is v2.0.0: nothing newer"):contains("WATCHING")
end)

prova.test("a refusal without a token names the token to set", {
  proves = "a rate-limited watcher says how to fix it instead of reading as watching",
}, function(t)
  local m = http.mock(t)
  m:on{ method = "GET", path = "/repos/o/r/issues/8" }:reply{ status = 403, json = { message = "rate limit" } }
  local r = child(t, m, remind('github.fixed("o/r#8")'))
  t:expect(r.stdout):never():contains("WATCHING")
  t:expect(r.stdout):contains("set GITHUB_TOKEN")
end)

prova.test("GITHUB_TOKEN is sent as a bearer token", function(t)
  local m = http.mock(t)
  m:on{ method = "GET", path = "/repos/o/r/issues/8" }:reply(function(req)
    local auth
    for k, v in pairs(req.headers) do if k:lower() == "authorization" then auth = v end end
    return { status = 200, json = { state = auth == "Bearer s3cret" and "closed" or "open" } }
  end)
  local r = child(t, m, remind('github.closed("o/r#8")'), "GITHUB_TOKEN=s3cret ")
  t:expect(r.stdout):contains("o/r#8 closed")
end)

prova.test("semver reads tags leniently, compares, and meets requirements", function(t)
  local m = http.mock(t)
  local r = child(t, m, [[
prova.test("semver", function(t)
  t:expect(semver.gt("v0.30.22", "0.30.18")):is_true()
  t:expect(semver.eq("v1", "1.0.0")):is_true()
  t:expect(semver.compare("2.0.0-rc.1", "2.0.0")):equals(-1)
  t:expect(semver.satisfies("v1.4.0", "^1.2")):is_true()
  t:expect(semver.satisfies("2.1.0", ">= 1.0, < 2.0")):is_false()
  t:expect(semver.parse("v3.2").minor):equals(2)
  t:expect(semver.valid("latest")):is_false()
  local ok, err = pcall(semver.gt, "latest", "1.0.0")
  t:expect(ok):is_false()
  t:expect(tostring(err)):contains('"latest" is not a version')
end)
]])
  t:expect(r.code, r.stdout):equals(0)
end)

prova.test("fixed reads every page of a long issue's events", {
  proves = "a close after the first hundred events is still found, not read as closed with no commit",
}, function(t)
  local m = http.mock(t)
  m:on{ method = "GET", path = "/repos/o/r/issues/8" }:reply{ status = 200, json = CLOSED }
  m:on{ method = "GET", path = "/repos/o/r/issues/8/events" }:reply(function(req)
    local page = tonumber(req.query.page) or 1
    if page == 1 then
      local full = {}
      for i = 1, 100 do full[i] = { event = "labeled" } end
      return { status = 200, json = full }
    end
    return { status = 200, json = { { event = "closed", commit_id = "abc123" } } }
  end)
  m:on{ method = "GET", path = "/repos/o/r/releases/latest" }:reply{ status = 200, json = { tag_name = "v2.0.0" } }
  m:on{ method = "GET", path = "/repos/o/r/compare/v2.0.0...abc123" }:reply{ status = 200, json = { status = "behind" } }
  t:expect(child(t, m, remind('github.fixed("o/r#8")')).stdout):contains("o/r#8 is fixed in v2.0.0")
end)

prova.test("fixed says so when another repository's commit closed the issue", {
  proves = "a commit compare can't find reads as a reason, not a raised condition",
}, function(t)
  local m = gh(t, CLOSED, "f0rk99", true)
  m:on{ method = "GET", path = "/repos/o/r/compare/v2.0.0...f0rk99" }:reply{ status = 404, json = { message = "Not Found" } }
  local r = child(t, m, remind('github.fixed("o/r#8")'))
  t:expect(r.stdout):contains("o/r#8 was closed by a commit v2.0.0 can't be compared with")
  t:expect(r.stdout, "GitHub's 404 is named, so a missing token or tag reads differently"):contains("answered 404")
  t:expect(r.stdout):contains("likely outside o/r")
  t:expect(r.stdout):never():contains("condition raised")
end)

prova.test("an issue whose events never end is refused, not looped on", {
  proves = "the event walk is bounded: a page that is still full at GitHub's limit raises, naming it",
}, function(t)
  local m = http.mock(t)
  m:on{ method = "GET", path = "/repos/o/r/issues/8" }:reply{ status = 200, json = CLOSED }
  m:on{ method = "GET", path = "/repos/o/r/issues/8/events" }:reply(function()
    local full = {}
    for i = 1, 100 do full[i] = { event = "labeled" } end
    return { status = 200, json = full }
  end)
  local r = child(t, m, remind('github.fixed("o/r#8")'))
  t:expect(r.stdout):contains("events has more than 3000 entries")
end)

local function pr(t, state, reviews)
  local m = http.mock(t)
  m:on{ method = "GET", path = "/repos/o/r/pulls/9" }:reply{ status = 200, json = state }
  m:on{ method = "GET", path = "/repos/o/r/pulls/9/reviews" }:reply{ status = 200, json = reviews }
  return m
end

local OPEN_PR = { state = "open", merged_at = json.null }

prova.test("approved waits for an approval and fires naming who gave it", {
  proves = "a lane that merges on approval learns it from its suite, without polling GitHub",
}, function(t)
  local r = child(t, pr(t, OPEN_PR, { { user = { login = "ana" }, state = "COMMENTED" } }), remind('github.approved("o/r#9")'))
  t:expect(r.stdout):contains("WATCHING")
  r = child(t, pr(t, OPEN_PR, {
    { user = { login = "ana" }, state = "APPROVED" }, { user = { login = "bo" }, state = "COMMENTED" } }),
    remind('github.approved("o/r#9")'))
  t:expect(r.stdout):contains("o/r#9 approved by ana")
end)

prova.test("approved holds while any reviewer's latest review requests changes", {
  proves = "a reviewer's latest review is theirs: changes requested after an approval, or by another reviewer, blocks it",
}, function(t)
  local r = child(t, pr(t, OPEN_PR, {
    { user = { login = "ana" }, state = "APPROVED" }, { user = { login = "bo" }, state = "CHANGES_REQUESTED" } }),
    remind('github.approved("o/r#9")'))
  t:expect(r.stdout):contains("WATCHING")
  r = child(t, pr(t, OPEN_PR, {
    { user = { login = "bo" }, state = "CHANGES_REQUESTED" }, { user = { login = "bo" }, state = "APPROVED" } }),
    remind('github.approved("o/r#9")'))
  t:expect(r.stdout, "bo's latest review approves"):contains("o/r#9 approved by bo")
end)

prova.test("an approval of an earlier head never fires it, and is named as earlier beside a current one", {
  proves = "GitHub keeps an approval across pushes, so a reminder that read it as current would report an unreviewed head approved",
}, function(t)
  local HEAD = { state = "open", merged_at = json.null, head = { sha = "c0ffee000000000000000000000000000000beef" } }
  local r = child(t, pr(t, HEAD, { { user = { login = "ana" }, state = "APPROVED", commit_id = "0ld000000000000000000000000000000000000a" } }),
    remind('github.approved("o/r#9")'))
  t:expect(r.stdout, "a lane acting on DUE must not act on an unreviewed head"):contains("WATCHING")
  t:expect(r.stdout):never():contains("o/r#9 approved by")
  r = child(t, pr(t, HEAD, {
    { user = { login = "ana" }, state = "APPROVED", commit_id = "0ld000000000000000000000000000000000000a" },
    { user = { login = "bo" }, state = "APPROVED", commit_id = HEAD.head.sha } }),
    remind('github.approved("o/r#9")'))
  t:expect(r.stdout, "bo approved the current head; ana's is named as earlier"):contains("o/r#9 approved by bo; ana approved an earlier head")
end)

prova.test("approved on a merged PR says it merged", function(t)
  local r = child(t, pr(t, { state = "closed", merged_at = "2026-12-09T00:00:00Z" }, {}), remind('github.approved("o/r#9")'))
  t:expect(r.stdout):contains("o/r#9 merged")
end)
