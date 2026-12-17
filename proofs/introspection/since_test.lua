--- A package author chooses a `[requires] prova` floor from what introspect says each API needs
--- (docs/design/agent-ergonomics.md#introspect-says-since), and a release stamps the APIs it adds.

local COVERS = "docs/design/agent-ergonomics.md#introspect-says-since"

local function introspect(t, filter)
  local r = shell.run({ prova.bin, "introspect", filter }, { timeout = "30s", cwd = t:tempdir() })
  t:expect(r.code, r.stderr):equals(0)
  return r.stdout
end

prova.test("introspect says when each API shipped, and whether that is exact or an upper bound", {
  covers = COVERS,
}, function(t)
  t:expect(introspect(t, "shell.run"), "a function bisected to its first release"):contains("since 0.1.0")
  local stdin = introspect(t, "stdin")
  t:expect(stdin, "a field its stubs carried before options were enforced"):contains("stubbed since 0.16.0")
  t:expect(introspect(t, "date.days_since"), "a function first stubbed when the stubs met the runtime")
    :contains("since 0.30.13")

  local r = shell.run({ prova.bin, "eval", [[
    for _, row in ipairs(prova.help("shell.run")) do
      if row.name == "shell.run" then return row.name .. " " .. row.since .. " " .. tostring(row.since_exact) end
    end
  ]] }, { timeout = "30s", cwd = t:tempdir() })
  t:expect(r.stdout, "prova.help carries it as data:\n" .. r.stderr):contains("shell.run 0.1.0 true")
end)

prova.test("a release stamps each new API's row with its version, and a rerun changes nothing", {
  covers = COVERS,
}, function(t)
  local dir = t:tempdir()
  local table = dir .. "/since.toml"
  fs.write(table, '[since]\n"shell.run" = "0.1.0"\n"junit.claims" = "next"\n"fs.copy"="next"\n"fs.glob"   =  "next" \n[stubbed]\n"Context:manage" = "next"\n')
  local script = prova.root .. "/scripts/since-release.sh"
  t:expect(shell.run({ script, "0.30.33", table }).code):equals(0)
  local once = fs.read(table)
  t:expect(once, "no row is left unstamped"):never():contains('"next"')
  t:expect(once):contains('"junit.claims" = "0.30.33"')
  t:expect(once):contains('"Context:manage" = "0.30.33"')
  t:expect(once, "any spacing around = is stamped"):contains('"fs.copy"="0.30.33"')
  t:expect(once):contains('"fs.glob"   =  "0.30.33"')
  t:expect(once, "a stamped row is left as it was"):contains('"shell.run" = "0.1.0"')
  t:expect(shell.run({ script, "0.30.34", table }).code):equals(0)
  t:expect(fs.read(table), "a rerun changes nothing"):equals(once)

  local workflow = fs.read(prova.root .. "/.github/workflows/prepare-release.yml")
  t:expect(workflow, "prepare-release stamps the table"):contains('scripts/since-release.sh "${version}"')
  t:expect(workflow, "…in the release commit"):contains("git commit --amend --no-edit")
end)
