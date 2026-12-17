--- A test file run with no prova.toml anywhere above it gets the same default globals a manifest
--- with no `[globals]` gets: `shell`, `fs` and the rest. With none it saw them as nil, and said nothing
--- of why, so the first proof a newcomer wrote failed on `attempt to index a nil value`.

prova.test("a bare file sees the default globals", {
  proves = "no manifest means the default [globals], never none",
}, function(t)
  local dir = t:tempdir("bare")
  fs.write(dir .. "/a_test.lua", table.concat({
    'prova.test("globals", {}, function(t)',
    '  t:expect(type(shell), "shell"):equals("table")',
    '  t:expect(type(fs), "fs"):equals("table")',
    '  t:expect(type(json), "json"):equals("table")',
    'end)',
  }, "\n") .. "\n")
  local r = shell.run({ prova.bin, "a_test.lua" }, { cwd = dir, merge_stderr = true, check = false })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("1 passed, 0 failed")
end)
