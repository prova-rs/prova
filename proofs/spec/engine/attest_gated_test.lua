--- GATED (docs/plans/attest-gated-claims.md): a claim whose only missing evidence is proofs this host
--- held back — a `requires` it answered no to, a switch not thrown — is said apart from one that is
--- missing. It fails by default, and `--gated=warn` accepts it for one run, saying GATED all the same.
--- The record keeps the gate by value, so nothing read back from a reason's words can soften a NOT.

local function sh(cmd, cwd)
  local r = shell.run(cmd, { cwd = cwd, merge_stderr = true })
  if r.code ~= 0 then error(cmd .. " failed: " .. (r.stdout or "")) end
end

--- A git package with four claims:
--- - `live`: one proof, which needs `live` (yes only when LIVE=yes; otherwise the probe answers no).
--- - `broken`: one proof, which needs `broken`, whose probe fails every time: it cannot answer.
--- - `costly`: one proof, behind the `costly` switch.
--- - `plain`: one proof that always runs.
--- `opts.second` adds a second `live` proof, red when FAIL is set; `opts.only_gated` drops `broken`,
--- so every claim but the gated ones attests.
local function mkpkg(ctx, opts)
  opts = opts or {}
  local dir = ctx:tempdir()
  local proj = dir .. "/pkg"
  fs.write(proj .. "/prova.toml", [==[
[run]
proofs = ["proofs"]

[capabilities]
live = { command = "sh", probe = ["-c", "echo ${LIVE:-no}"], expect = "yes", version = false }
broken = { command = "sh", probe = ["-c", "exit 3"], version = false, retries = 1 }

[[specs.source]]
type = "directory"
path = "docs"
]==])
  fs.write(proj .. "/docs/design.md", [[
# Design

<!-- claim: live -->
It holds against the live service.

<!-- claim: broken -->
It holds where the broken probe says so.

<!-- claim: costly -->
It holds under load.

<!-- claim: plain -->
It holds.
]])
  fs.write(proj .. "/proofs/gated_test.lua", opts.only_gated and [[
prova.test("live holds", { covers = "docs/design.md#live", requires = { "live" } }, function(t)
  t:expect(1):equals(1)
end)
prova.test("costly holds", { covers = "docs/design.md#costly", switch = "costly" }, function(t)
  t:expect(1):equals(1)
end)
prova.test("plain holds", { covers = "docs/design.md#plain" }, function(t)
  t:expect(1):equals(1)
end)
]] or [[
prova.test("live holds", { covers = "docs/design.md#live", requires = { "live" } }, function(t)
  t:expect(1):equals(1)
end)
prova.test("broken holds", { covers = "docs/design.md#broken", requires = { "broken" } }, function(t)
  t:expect(1):equals(1)
end)
prova.test("costly holds", { covers = "docs/design.md#costly", switch = "costly" }, function(t)
  t:expect(1):equals(1)
end)
prova.test("plain holds", { covers = "docs/design.md#plain" }, function(t)
  t:expect(1):equals(1)
end)
]])
  if opts.only_gated then
    fs.write(proj .. "/docs/design.md", "# Design\n\n<!-- claim: live -->\nLive.\n\n<!-- claim: costly -->\nCostly.\n\n"
      .. "<!-- claim: plain -->\nPlain.\n")
  end
  if opts.second then
    fs.write(proj .. "/proofs/second_test.lua", [[
prova.test("live holds twice", { covers = "docs/design.md#live" }, function(t)
  t:expect(os.getenv("FAIL") == nil, "FAIL is unset"):is_true()
end)
]])
  end
  sh("git init -q && git add -A && git -c user.email=p@x -c user.name=p commit -q -m init", proj)
  return proj, dir
end

local function run(proj, args, env)
  return shell.run(prova.bin .. " " .. args, { cwd = proj, merge_stderr = true, env = env })
end

local function line_of(out, address)
  for line in (out .. "\n"):gmatch("([^\n]*)\n") do
    if line:find(address, 1, true) then return line end
  end
  return ""
end

prova.test("a claim whose proof this host answered no to is GATED, and fails by default", {
  covers = "docs/design/lifecycle.md#a-claim-not-run-here-is-gated",
  proves = "a requires-gated claim read NOT, the same as a missing proof, so no gate could tell the two apart",
}, function(t)
  local proj = mkpkg(t)
  run(proj, "-s costly")
  local r = run(proj, "attest docs/design.md#live")
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):contains("GATED")
  t:expect(r.stdout):contains('needs "live"')
  t:expect(r.stdout):contains("--gated=warn")
end)

prova.test("--format json says a gated claim's verdict as gated, and --gated=warn accepts it there too", {
  covers = "docs/design/lifecycle.md#a-claim-not-run-here-is-gated",
  proves = "the JSON verdict and the MCP tool share one mapping; without a gated case in it, a gated claim had no JSON verdict",
}, function(t)
  local proj = mkpkg(t)
  run(proj, "-s costly")
  local r = run(proj, "attest docs/design.md#live --format json")
  t:expect(r.code, "gated fails by default\n" .. r.stdout):equals(1)
  local v = json.decode(r.stdout)
  t:expect(v.verdict):equals("gated")
  t:expect(v.attested):equals(false)
  t:expect(v.reason):contains("not run here")
  t:expect(run(proj, "attest docs/design.md#live --format json --gated=warn").code, "accepted for this run"):equals(0)
end)

prova.test("--gated=warn accepts a gated claim for the run, still saying GATED and the tally", {
  covers = "docs/design/lifecycle.md#a-claim-not-run-here-is-gated",
}, function(t)
  local proj = mkpkg(t)
  run(proj, "-s costly")
  local all = run(proj, "attest")
  t:expect(all.code, "GATED fails the whole gate by default\n" .. all.stdout):equals(1)
  t:expect(all.stdout):contains("2 of 4 attested, 1 gated (not run here)")

  local warn = run(proj, "attest --gated=warn")
  t:expect(line_of(warn.stdout, "#live"), "said GATED all the same"):contains("GATED")
  t:expect(warn.stdout):contains("2 of 4 attested, 1 gated (not run here)")
  t:expect(warn.code, "the broken claim is still NOT, so warn does not pass it\n" .. warn.stdout):equals(1)

  local one = run(proj, "attest docs/design.md#live --gated=warn")
  t:expect(one.code, "the one gated claim is accepted\n" .. one.stdout):equals(0)
  t:expect(one.stdout):contains("not attested")
end)

prova.test("where every other claim attests, gated claims fail the gate by default and pass it under --gated=warn", {
  covers = "docs/design/lifecycle.md#a-claim-not-run-here-is-gated",
}, function(t)
  local proj = mkpkg(t, { only_gated = true })
  run(proj, "")
  local strict = run(proj, "attest")
  t:expect(strict.stdout):contains("1 of 3 attested, 2 gated (not run here)")
  t:expect(strict.code, "GATED fails by default\n" .. strict.stdout):equals(1)
  local warn = run(proj, "attest --gated=warn")
  t:expect(warn.code, "accepted for this run\n" .. warn.stdout):equals(0)
  t:expect(warn.stdout):contains("1 of 3 attested, 2 gated (not run here)")
end)

prova.test("a second covering proof that fails keeps the claim NOT, even under --gated=warn", {
  covers = "docs/design/lifecycle.md#a-claim-not-run-here-is-gated",
}, function(t)
  local proj = mkpkg(t, { second = true })
  run(proj, "-s costly", { FAIL = "1" })
  local r = run(proj, "attest docs/design.md#live --gated=warn")
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):contains("NOT attested")
  t:expect(r.stdout):never():contains("GATED")
end)

prova.test("a switch not thrown gates; the same proof left out by a selection is NOT", {
  covers = "docs/design/lifecycle.md#a-claim-not-run-here-is-gated",
}, function(t)
  local proj = mkpkg(t)
  run(proj, "")
  local off = run(proj, "attest docs/design.md#costly")
  t:expect(off.stdout):contains("GATED")
  t:expect(off.stdout):contains('switch "costly" not thrown')

  run(proj, "-s costly --node 'plain holds'")
  local deselected = run(proj, "attest docs/design.md#costly")
  t:expect(deselected.code):equals(1)
  t:expect(deselected.stdout):never():contains("GATED")
  t:expect(deselected.stdout):contains("deselected")
end)

prova.test("a probe that cannot answer is unclear, never unavailable: its claim stays NOT", {
  covers = "docs/design/lifecycle.md#unclear-is-not-unavailable",
  proves = "a probe that failed on every attempt read as a host without the tool",
}, function(t)
  local proj = mkpkg(t)
  local ran = run(proj, "-s costly")
  t:expect(ran.stdout, "the skip says why"):contains("could not answer")
  local r = run(proj, "attest docs/design.md#broken --gated=warn")
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):never():contains("GATED")
end)

prova.test("GATED is decided by the record's value: a reason's words alone, or an older record, read NOT", {
  covers = "docs/design/lifecycle.md#a-claim-not-run-here-is-gated",
}, function(t)
  local proj, dir = mkpkg(t)
  run(proj, "-s costly --record " .. dir .. "/r.json")
  local record = json.decode(fs.read(dir .. "/r.json"))
  local found = false
  for _, s in ipairs(record.skipped) do
    if s.requires then
      found = true
      t:expect(s.requires):equals("live")
      t:expect(s.reason):contains('requires "live"')
      s.requires = nil
    end
  end
  t:expect(found, "the record keeps the requires on the skip"):is_true()
  fs.write(dir .. "/older.json", json.encode(record))
  local r = run(proj, "attest docs/design.md#live --record " .. dir .. "/older.json --gated=warn")
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):never():contains("GATED")
end)

prova.test("over several records, a claim is GATED only when every record held it back", {
  covers = "docs/design/lifecycle.md#a-claim-not-run-here-is-gated",
}, function(t)
  local proj, dir = mkpkg(t)
  run(proj, "-s costly --record " .. dir .. "/a.json")
  run(proj, "-s costly --record " .. dir .. "/b.json")
  run(proj, "-s costly --record " .. dir .. "/c.json", { LIVE = "yes" })

  local neither = run(proj, "attest docs/design.md#live --record " .. dir .. "/a.json --record " .. dir .. "/b.json")
  t:expect(neither.stdout, neither.stdout):contains("GATED")

  local one = run(proj, "attest docs/design.md#live --record " .. dir .. "/a.json --record " .. dir .. "/c.json")
  t:expect(one.code, "the leg that has it attests it\n" .. one.stdout):equals(0)
  t:expect(one.stdout):contains("ATTESTED")
end)

prova.test("owed names each claim the last run held back as GATED", {
  covers = "docs/design/lifecycle.md#owed-names-the-gated",
}, function(t)
  local proj = mkpkg(t)
  run(proj, "-s costly")
  local r = run(proj, "owed")
  t:expect(line_of(r.stdout, "#live")):contains("GATED")
  t:expect(line_of(r.stdout, "#broken"), "an unclear probe is not owed as gated"):never():contains("GATED")
end)

prova.test("--gated takes fail or warn: fail is the default, anything else is refused by name", {
  covers = "docs/design/lifecycle.md#a-claim-not-run-here-is-gated",
}, function(t)
  local proj = mkpkg(t)
  run(proj, "-s costly")
  t:expect(run(proj, "attest docs/design.md#live --gated=fail").code):equals(1)
  local bad = run(proj, "attest --gated=maybe")
  t:expect(bad.code):equals(78)
  t:expect(bad.stdout):contains("fail")
  t:expect(bad.stdout):contains("warn")
end)
