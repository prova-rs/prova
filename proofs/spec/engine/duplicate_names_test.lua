--- A test's full name is registered once per collection
--- (docs/design/agent-ergonomics.md#duplicate-test-name-refused).
---
--- The full name is the address every surface keys on — `--node`, `-k`, reuse, the flake ledger,
--- junit — so two tests sharing one are one ambiguous address, not two proofs. The second is
--- refused at collection, by name, naming both declaration sites and the fix.
---
--- Every case drives the SUBJECT: the sandbox package is run by `prova.bin`, so the refusal proven
--- here is this tree's, not the conductor's.

local scaffold = require("scaffold")

local function ran(t, name, proofs)
  local proj = scaffold.package(t, { name = name, proofs = proofs })
  return shell.run({ prova.bin }, { cwd = proj, merge_stderr = true, timeout = "60s" })
end

local PASS = 'function(t) t:expect(true):is_true() end'

prova.test("a second test with one full name under one parent is refused, naming both sites", {
  covers = "docs/design/agent-ergonomics.md#duplicate-test-name-refused",
  proves = "two tests at one address run together under `--node`, and a reuse or flake record written for one is read for the other — collected silently, the collision surfaces as a verdict nobody can attribute",
}, function(t)
  local r = ran(t, "same-parent", {
    ["cart_test.lua"] = 'prova.describe("checkout", function()\n'
      .. '  prova.test("totals the cart", ' .. PASS .. ')\n'
      .. '  prova.test("totals the cart", ' .. PASS .. ')\n'
      .. 'end)\n',
  })
  t:expect(r.code, "the run refuses"):never():equals(0)
  t:expect(r.stdout, "by its full name"):contains('test "cart_test › checkout › totals the cart" is already registered')
  t:expect(r.stdout, "…under its parent"):contains('under "cart_test › checkout"')
  t:expect(r.stdout, "…the first site"):contains("cart_test.lua:2")
  t:expect(r.stdout, "…and this one"):contains("cart_test.lua:3")
  t:expect(r.stdout, "…with the fix"):contains("give it a distinct title")
end)

prova.test("the same title under different parents, or in different files of one suite, is not refused", {
  covers = "docs/design/agent-ergonomics.md#duplicate-test-name-refused",
  proves = "the refusal is on the FULL name, not the title: a check that keyed on the title alone would refuse every suite whose describes reuse a natural phrasing, and the negative control is what makes the refusal above meaningful",
}, function(t)
  local r = ran(t, "different-parents", {
    ["suite.lua"] = 'suite.config{ name = "dup" }\n',
    ["a_test.lua"] = 'prova.test("totals the cart", ' .. PASS .. ')\n'
      .. 'prova.describe("checkout", function()\n  prova.test("totals the cart", ' .. PASS .. ')\nend)\n'
      .. 'prova.group("refunds", function(g)\n  g:test("totals the cart", ' .. PASS .. ')\nend)\n',
    ["b_test.lua"] = 'prova.test("totals the cart", ' .. PASS .. ')\n',
  })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "all four ran"):contains("4 passed")
end)

prova.test("a test_each naming two cases alike is refused, and says how case names are made", {
  covers = "docs/design/agent-ergonomics.md#duplicate-test-name-refused",
  proves = "a template whose placeholder repeats across cases collides with itself — the commonest way to mint a duplicate — and the fix is in the template, so the refusal names where a case's name comes from",
}, function(t)
  local r = ran(t, "test-each", {
    ["parse_test.lua"] = 'prova.test_each("parses {kind}", {\n'
      .. '  { kind = "csv", input = "a,b" },\n'
      .. '  { kind = "csv", input = "a;b" },\n'
      .. '}, ' .. PASS .. ')\n',
  })
  t:expect(r.code, "the run refuses"):never():equals(0)
  t:expect(r.stdout, "by the rendered case name"):contains('test "parse_test › parses csv" is already registered')
  t:expect(r.stdout, "…with the test_each teaching"):contains("test_each names each case")
end)
