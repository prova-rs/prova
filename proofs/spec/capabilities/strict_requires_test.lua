--- `--requires=strict`: a gate never reads a missing tool as a pass (docs/design/capabilities.md).
---
--- An unmet `requires` SKIPS on a person's host — the tool is not there, the proof does not apply.
--- Under a gate that skip read as a pass (K's swift leg; horai's upgrade row skipped all day, then
--- red), so a gate says `--requires=strict` (or `PROVA_REQUIRES=strict`) and the same leaf becomes an
--- INFRA failure of kind `requires-unmet`: the host's, so Herald holds rather than bouncing the author.
--- Said out loud, never inferred from HERALD_* or any other ambient context.
---
--- Driven through `prova.bin` against a scratch package: the mode is the RUN's, so only a nested
--- run proves the subject's handling of it (CLAUDE.md: proofs of runtime behavior go through prova.bin).

local prova_bin = assert(prova.bin, "prova.bin not injected by the runtime")

--- A tool no host has: `requires` of an undeclared name probes PATH, so this is surely unmet.
local ABSENT = "prova-no-such-tool-for-strict-requires"

local sandbox = prova.fixture("strict-requires-sandbox", Scope.File, function(ctx)
  local proj = ctx:tempdir() .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n[luals]\nmanage = "never"\n')
  fs.write(proj .. "/proofs/gated_test.lua", table.concat({
    'prova.test("needs the absent tool", { requires = { "' .. ABSENT .. '" } }, function(t) t:expect(1):equals(1) end)',
    'prova.test("needs a unix host", { requires = { "unix" } }, function(t) t:expect(1):equals(1) end)',
  }, "\n"))
  return proj
end)

--- Run the sandbox with `args`, under `env`; the node_finished events by path, and the result.
local function run(proj, args, env)
  local r = shell.run(prova_bin .. " --format json" .. (args and (" " .. args) or ""), { cwd = proj, env = env })
  local by = {}
  for line in r.stdout:gmatch("[^\n]+") do
    local ok, e = pcall(json.decode, line)
    if ok and type(e) == "table" and e.type == "node_finished" then by[e.path] = e end
  end
  return r, by
end

local function is_absent(v) return v == nil or v == json.null end

--- The strict-mode assertions both doors (flag, env) must meet.
local function expect_infra(t, r, by, door)
  t:expect(r.code, door .. ": an infra failure is a red run"):never():equals(0)
  local e = by["needs the absent tool"] or {}
  t:expect(e.outcome, door .. ": failed, never skipped"):equals("failed")
  t:expect(e.cause, door .. ": infra, by value"):equals("infra")
  t:expect(e.infra_kind, door .. ": its kind names why"):equals("requires-unmet")
  local line = e.cause_line or ""
  t:expect(line, door .. ": names the requirement"):contains(ABSENT)
  t:expect(line, door .. ": names the node"):contains("needs the absent tool")
  t:expect(line, door .. ": says why it is not a skip"):contains("strict: a gate never skips a requirement")
  local met = by["needs a unix host"] or {}
  t:expect(met.outcome, door .. ": a met requires still runs"):equals("passed")
end

prova.test("by default an unmet requires skips with its reason, and a met one runs", {
  covers = "docs/design/capabilities.md#requires-skips-by-default",
}, function(t)
  local r, by = run(t:use(sandbox))
  t:expect(r.code, "a skip is not a red"):equals(0)
  local e = by["needs the absent tool"] or {}
  t:expect(e.outcome, "skipped on a person's host"):equals("skipped")
  t:expect(e.message or "", "the skip names the requirement"):contains(ABSENT)
  t:expect(is_absent(e.cause), "a skip carries no infra cause"):equals(true)
  t:expect((by["needs a unix host"] or {}).outcome, "a met requires runs"):equals("passed")
end)

prova.test("--requires=strict makes an unmet requires an infra failure of kind requires-unmet", {
  covers = "docs/design/capabilities.md#strict-requires",
}, function(t)
  local r, by = run(t:use(sandbox), "--requires=strict")
  expect_infra(t, r, by, "--requires=strict")
end)

prova.test("PROVA_REQUIRES=strict is the same mode through the env door", {
  covers = "docs/design/capabilities.md#strict-requires",
}, function(t)
  local r, by = run(t:use(sandbox), nil, { PROVA_REQUIRES = "strict" })
  expect_infra(t, r, by, "PROVA_REQUIRES=strict")
end)

prova.test("an unknown requires mode is refused, never read as skip", {
  covers = "docs/design/capabilities.md#strict-requires",
}, function(t)
  local proj = t:use(sandbox)
  local flag = shell.run(prova_bin .. " --requires=strcit", { cwd = proj, merge_stderr = true })
  t:expect(flag.code, "a misspelled flag is a config error"):equals(78)
  t:expect(flag.stdout):contains("expected skip|strict")
  local env = shell.run(prova_bin, { cwd = proj, merge_stderr = true, env = { PROVA_REQUIRES = "strcit" } })
  t:expect(env.code, "a misspelled env value is a config error"):equals(78)
  t:expect(env.stdout):contains("PROVA_REQUIRES")
end)
