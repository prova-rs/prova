--- The run record's `executed_ms`, black-box: each executed leaf's own wall time, read from
--- `.prova/var/last-run.json` as a consumer reads it, so a leaf is priced from the record and never
--- from the human lines.

local sandbox = prova.fixture("leaf-time-sandbox", Scope.Test, function(ctx)
  local pkg = ctx:tempdir() .. "/pkg"
  fs.mkdir(pkg .. "/proofs")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/proofs/widget_test.lua", [[
prova.test("slow", function(t) shell.run("sleep 0.4", { check = true }); t:expect(1):equals(1) end)
prova.test("quick", function(t) t:expect(1):equals(1) end)
prova.test("red", function(t) t:expect(1):equals(2) end)
prova.test("gated", { requires = { "no-such-capability-anywhere" } }, function(t) t:expect(1):equals(1) end)
prova.group("grouped", function(g)
  g:test("inner", function(t) t:expect(1):equals(1) end)
end)
]])
  return { pkg = pkg }
end)

prova.test("each executed leaf carries its own time, keyed as executed is; a skipped one carries none", function(t)
  local sb = t:use(sandbox)
  local r = shell.run(prova.bin, { cwd = sb.pkg, env = { PROVA_VAR_DIR = "" }, merge_stderr = true })
  t:expect(r.code, "the red leaf makes the run red:\n" .. r.stdout):equals(1)
  local rec = json.decode(fs.read(sb.pkg .. "/.prova/var/last-run.json"))
  local ms = rec.executed_ms
  t:expect(ms ~= nil, "the record carries executed_ms"):is_true()
  t:expect(ms["widget_test › slow"] >= 400, "the slow leaf's own time, not the run's"):is_true()
  t:expect(ms["widget_test › quick"] < 400, "the quick leaf's own time"):is_true()
  t:expect(ms["widget_test › quick"] < rec.duration_ms, "a leaf's time is never the whole run's"):is_true()
  t:expect(type(ms["widget_test › red"]), "a red leaf executed too"):equals("number")
  t:expect(rec.executed["widget_test › red"]):equals("failed")
  t:expect(ms["widget_test › gated"], "a skipped leaf did not execute"):is_nil()
  t:expect(type(ms["widget_test › grouped › inner"]), "a grouped leaf has its own time"):equals("number")
  for leaf in pairs(ms) do
    t:expect(rec.executed[leaf] ~= nil, "keyed as executed is: " .. leaf):is_true()
  end
end)
