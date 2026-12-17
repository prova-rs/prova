prova.test("equals on two tables names their first difference by path", {
  proves = "a table mismatch is read by where it differs, never as `expected <table>, got <table>` alone",
}, function(t)
  local dir = t:tempdir("tables")
  fs.write(dir .. "/t_test.lua", [[
prova.test("nested", {}, function(t) t:expect({ 1, { x = 2 } }):equals({ 1, { x = 3 } }) end)
prova.test("extra", {}, function(t) t:expect({ a = 1, b = 2 }):equals({ a = 1 }) end)
prova.test("missing", {}, function(t) t:expect({ a = 1 }):equals({ a = 1, b = 2 }) end)
prova.test("scalar", {}, function(t) t:expect(1):equals(2) end)
]])
  local r = shell.run({ prova.bin, dir .. "/t_test.lua" }, { cwd = dir, merge_stderr = true, check = false })
  t:expect(r.code):equals(1)
  t:expect(r.stdout):contains("first difference at [2].x: expected 3, got 2")
  t:expect(r.stdout):contains("first difference at b: expected nothing, got 2")
  t:expect(r.stdout):contains("first difference at b: expected 2, got nothing")
  t:expect(r.stdout, "a scalar keeps its plain line"):contains("expected 2, got 1\n")
end)
