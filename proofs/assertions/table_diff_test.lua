prova.test("equals on two tables names their first difference by path", {
  proves = "a table mismatch is read by where it differs, never as `expected <table>, got <table>` alone",
}, function(t)
  local dir = t:tempdir("tables")
  fs.write(dir .. "/t_test.lua", [[
prova.test("nested", {}, function(t) t:expect({ 1, { x = 2 } }):equals({ 1, { x = 3 } }) end)
prova.test("extra", {}, function(t) t:expect({ a = 1, b = 2 }):equals({ a = 1 }) end)
prova.test("missing", {}, function(t) t:expect({ a = 1 }):equals({ a = 1, b = 2 }) end)
prova.test("scalar", {}, function(t) t:expect(1):equals(2) end)
prova.test("two", {}, function(t) t:expect({ zeta = 1, alpha = 2, mid = 3 }):equals({ zeta = 9, alpha = 9, mid = 9 }) end)
]])
  local r = shell.run({ prova.bin, dir .. "/t_test.lua" }, { cwd = dir, merge_stderr = true, check = false })
  t:expect(r.code):equals(1)
  t:expect(r.stdout):contains("first difference at [2].x: expected 3, got 2")
  t:expect(r.stdout):contains("first difference at b: expected nothing, got 2")
  t:expect(r.stdout):contains("first difference at b: expected 2, got nothing")
  t:expect(r.stdout, "a scalar keeps its plain line"):contains("expected 2, got 1\n")
  t:expect(r.stdout, "of several, the first key in order is named"):contains("first difference at alpha: expected 9, got 2")
end)

prova.test("boolean keys are walked false before true", {
  proves = "a diff over boolean keys names the same one on every run",
}, function(t)
  local dir = t:tempdir("bools")
  fs.write(dir .. "/b_test.lua",
    "prova.test('b', {}, function(t) t:expect({ [true] = 1, [false] = 2 }):equals({ [true] = 9, [false] = 9 }) end)\n")
  for _ = 1, 5 do
    local r = shell.run({ prova.bin, dir .. "/b_test.lua" }, { cwd = dir, merge_stderr = true, check = false })
    t:expect(r.stdout):contains("first difference at [false]")
  end
end)

prova.test("the difference named is the same on every run", {
  proves = "Lua's hash order varies between runs; the key a diff names must not",
}, function(t)
  local dir = t:tempdir("stable")
  local keys = {}
  for i = 1, 12 do keys[#keys + 1] = string.format("k%02d = %d", i, i) end
  fs.write(dir .. "/s_test.lua", "prova.test('many', {}, function(t) t:expect({ " .. table.concat(keys, ", ")
    .. " }):equals({ " .. table.concat(keys, ", "):gsub("= %d+", "= 0") .. " }) end)\n")
  for _ = 1, 5 do
    local r = shell.run({ prova.bin, dir .. "/s_test.lua" }, { cwd = dir, merge_stderr = true, check = false })
    t:expect(r.stdout):contains("first difference at k01: expected 0, got 1")
  end
end)
