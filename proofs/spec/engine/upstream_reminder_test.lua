--- The `learn reminders` example for waiting on an upstream fix, run as printed: the Lua block is
--- read out of `prova learn reminders` (the reader's path) and declared in a child package whose
--- GITHUB_API_URL is a mocked GitHub. The builders' every state is proven in github_package_test;
--- this holds the taught example to working. Hermetic: nothing leaves the host.

local function example()
  local r = shell.run(prova.bin .. " learn reminders", { merge_stderr = true })
  local block = r.stdout:match("## Waiting on an upstream fix.-```lua\n(.-)```")
  assert(block, "the upstream example is no longer in `prova learn reminders`")
  return block
end

local function world(t, contained)
  local m = http.mock(t)
  m:on{ method = "GET", path = "/repos/prova-rs/prova/issues/8" }:reply{ status = 200,
    json = { state = "closed", state_reason = "completed" } }
  m:on{ method = "GET", path = "/repos/prova-rs/prova/issues/8/events" }:reply{ status = 200,
    json = { { event = "closed", commit_id = "f1x" } } }
  m:on{ method = "GET", path = "/repos/prova-rs/prova/releases/latest" }:reply{ status = 200,
    json = { tag_name = "v0.30.23" } }
  m:on{ method = "GET", path = "/repos/prova-rs/prova/compare/v0.30.23...f1x" }:reply{ status = 200,
    json = { status = contained and "behind" or "ahead" } }
  local proj = t:tempdir() .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/upstream_test.lua",
    'prova.test("holds", function(t) t:expect(1):equals(1) end)\n' .. example())
  local env = "env -u GITHUB_TOKEN -u GH_TOKEN GITHUB_API_URL=" .. m.url .. " "
  t:expect(shell.run(env .. prova.bin, { cwd = proj, merge_stderr = true }).code):equals(0)
  return shell.run(env .. prova.bin .. " reminders", { cwd = proj, merge_stderr = true })
end

prova.test("the taught example watches while no release carries the fix", function(t)
  t:expect(world(t, false).stdout):contains("WATCHING")
end)

prova.test("the taught example fires once a release carries the fix, saying what to undo", {
  proves = "an agent running the suite after the fix ships is told which release, and what to take out",
}, function(t)
  local r = world(t, true)
  t:expect(r.stdout):contains("prova-rs/prova#8 is fixed in v0.30.23")
  t:expect(r.stdout):contains("drop the backfill text filter")
end)
