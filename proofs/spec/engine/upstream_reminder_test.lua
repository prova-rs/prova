--- The `learn reminders` recipe for waiting on an upstream fix, run as printed: the Lua block is read
--- out of `prova learn reminders` (the reader's path), pointed at a mocked GitHub API instead of
--- api.github.com, and declared in a child package. Its four worlds are an open issue (watching), an
--- issue closed after the latest release (watching: merged is not usable), one closed before it (due,
--- naming the release), and one closed as not planned (due, saying so). Hermetic: nothing leaves the
--- host.

local function recipe()
  local r = shell.run(prova.bin .. " learn reminders", { merge_stderr = true })
  local block = r.stdout:match("## Waiting on an upstream fix.-```lua\n(.-)```")
  assert(block, "the upstream recipe is no longer in `prova learn reminders`")
  return block
end

local function world(t, issue, release)
  local m = http.mock(t)
  m:on{ method = "GET", path = "/repos/prova-rs/prova/issues/8" }:reply{ status = 200, json = issue }
  m:on{ method = "GET", path = "/repos/prova-rs/prova/releases/latest" }:reply{ status = 200, json = release }
  local proj = t:tempdir() .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  local body = recipe():gsub("https://api%.github%.com/", function() return m.url .. "/" end)
  fs.write(proj .. "/proofs/upstream_test.lua",
    'prova.test("holds", function(t) t:expect(1):equals(1) end)\n' .. body)
  t:expect(shell.run(prova.bin, { cwd = proj, merge_stderr = true }).code):equals(0)
  return shell.run(prova.bin .. " reminders", { cwd = proj, merge_stderr = true })
end

local RELEASE = { tag_name = "v0.30.22", published_at = "2026-12-09T20:00:00Z" }

prova.test("an open upstream issue keeps the reminder watching", {
  proves = "an open issue is not a fix, so nothing is owed yet",
}, function(t)
  local r = world(t, { state = "open" }, RELEASE)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("WATCHING")
end)

prova.test("an issue closed after the latest release keeps watching", {
  proves = "closed means merged, not released: the reminder waits for a release that carries the fix",
}, function(t)
  local r = world(t, { state = "closed", state_reason = "completed", closed_at = "2026-12-10T09:00:00Z" }, RELEASE)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("WATCHING")
end)

prova.test("an issue a later release carries makes the reminder due, naming the release", {
  proves = "once a release carries the fix, the agent running the suite is told what to undo and what to bump to",
}, function(t)
  local r = world(t, { state = "closed", state_reason = "completed", closed_at = "2026-12-09T18:00:00Z" }, RELEASE)
  t:expect(r.code, r.stdout):never():equals(0)
  t:expect(r.stdout):contains("fixed in v0.30.22")
  t:expect(r.stdout):contains("drop the backfill text filter")
end)

prova.test("an issue closed as not planned makes the reminder due, saying so", {
  proves = "a refused fix is news too: the workaround stays, and the reminder says to keep it",
}, function(t)
  local r = world(t, { state = "closed", state_reason = "not_planned", closed_at = "2026-12-09T18:00:00Z" }, RELEASE)
  t:expect(r.code, r.stdout):never():equals(0)
  t:expect(r.stdout):contains("not planned")
end)
