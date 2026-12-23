--- `--touched <path>` (docs/plans/resume.md, "Touched"): a run asked for what a change reaches
--- runs each leaf whose declared `inputs`, or own proof file, meet a touched path, and every leaf
--- paths can't judge (undeclared, live), which always run. It says what it made of the run in one
--- line, and the record names each leaf it left among its deselected: a narrow green is never read
--- as a whole one. A change to what any proof may read (the manifest, `.prova/`, a Lua helper)
--- runs every leaf, and says why.

local sandbox = prova.fixture("touched-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg = root .. "/pkg"
  local outside = root .. "/outside"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(pkg .. "/src")
  fs.mkdir(pkg .. "/docs")
  fs.mkdir(outside)
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/src/a.txt", "alpha\n")
  fs.write(pkg .. "/src/b.txt", "beta\n")
  fs.write(pkg .. "/docs/x.md", "x\n")
  fs.write(pkg .. "/lib.lua", "return {}\n")
  fs.mkdir(pkg .. "/helpers")
  fs.write(pkg .. "/helpers/util.lua", "return {}\n")
  fs.write(outside .. "/f.txt", "far\n")
  shell.run({ "ln", "-s", outside, pkg .. "/linked" }, { check = true })
  fs.write(pkg .. "/proofs/widget_test.lua", [[
prova.test("on a", { inputs = { "src/a.txt" } }, function(t) t:expect(1):equals(1) end)
prova.test("on src", { inputs = { "src" } }, function(t) t:expect(1):equals(1) end)
prova.test("on docs", { inputs = { "docs/**" } }, function(t) t:expect(1):equals(1) end)
prova.test("via link", { inputs = { "linked/**" } }, function(t) t:expect(1):equals(1) end)
prova.test("live", { inputs = { live = "it boots the daemon" } }, function(t) t:expect(1):equals(1) end)
prova.test("plain", function(t) t:expect(1):equals(1) end)
]])
  fs.write(pkg .. "/proofs/other_test.lua", [[
prova.test("other", { inputs = { "docs/x.md" } }, function(t) t:expect(1):equals(1) end)
]])
  return { pkg = pkg, outside = outside }
end)

local function run(sb, args)
  local r = shell.run(prova.bin .. " " .. args, { cwd = sb.pkg, env = { PROVA_VAR_DIR = "" }, merge_stderr = true })
  local record = json.decode(fs.read(sb.pkg .. "/.prova/var/last-run.json"))
  local ran, left = {}, {}
  for path in pairs(record.executed) do ran[path:match("› (.+)$")] = true end
  for _, path in ipairs(record.deselected) do left[path:match("› (.+)$")] = true end
  return r, ran, left
end

prova.test("a touched input runs its leaves and the ones paths can't judge, and names the ones it left", function(t)
  local sb = t:use(sandbox)
  local r, ran, left = run(sb, "--touched src/a.txt")
  t:expect(r.code, r.stdout):equals(0)
  t:expect(ran["on a"], "its input is touched"):is_true()
  t:expect(ran["on src"], "a directory stands for what's under it"):is_true()
  t:expect(ran["live"], "a live leaf always runs"):is_true()
  t:expect(ran["plain"], "an undeclared leaf always runs"):is_true()
  t:expect(left["on docs"], "the record names a left leaf"):is_true()
  t:expect(left["via link"]):is_true()
  t:expect(left["other"]):is_true()
  t:expect(r.stdout):contains("--touched: 2 met the paths, 2 ran regardless (undeclared, live, naming a variable or cargo:dep-info), 3 left")
end)

prova.test("a deleted file meets the directory it was under", function(t)
  local sb = t:use(sandbox)
  local _, ran, left = run(sb, "--touched src/gone.txt")
  t:expect(ran["on src"]):is_true()
  t:expect(left["on a"]):is_true()
end)

prova.test("a change behind a link meets the glob that reads through it", function(t)
  local sb = t:use(sandbox)
  local _, ran, left = run(sb, "--touched " .. sb.outside .. "/f.txt")
  t:expect(ran["via link"]):is_true()
  t:expect(left["on a"]):is_true()
end)

prova.test("a touched proof file runs its own leaves", function(t)
  local sb = t:use(sandbox)
  local _, ran, left = run(sb, "--touched proofs/other_test.lua")
  t:expect(ran["other"]):is_true()
  t:expect(left["on docs"]):is_true()
end)

prova.test("--touched-from reads one path a line", function(t)
  local sb = t:use(sandbox)
  fs.write(sb.pkg .. "/../paths.txt", "docs/x.md\n\n")
  local _, ran, left = run(sb, "--touched-from ../paths.txt")
  t:expect(ran["on docs"]):is_true()
  t:expect(ran["other"]):is_true()
  t:expect(left["on a"]):is_true()
end)

prova.test("the manifest or a Lua helper touched runs every leaf, and says why", function(t)
  local sb = t:use(sandbox)
  for _, path in ipairs({ "prova.toml", "lib.lua" }) do
    local r, ran = run(sb, "--touched " .. path)
    t:expect(ran["on a"] and ran["on docs"] and ran["via link"] and ran["other"], path):is_true()
    t:expect(r.stdout, path):contains("--touched: " .. path .. " is touched")
    t:expect(r.stdout, path):contains("every selected test runs")
  end
end)

prova.test("a touched directory meets every input under it, and its own proof files", function(t)
  local sb = t:use(sandbox)
  local r, ran, left = run(sb, "--touched src")
  t:expect(r.code, r.stdout):equals(0)
  t:expect(ran["on a"], "src/a.txt is under the touched directory"):is_true()
  t:expect(ran["on src"]):is_true()
  t:expect(left["on docs"]):is_true()
  t:expect(left["other"]):is_true()
  local _, ran2, left2 = run(sb, "--touched proofs/")
  t:expect(ran2["other"], "a proof file under the touched directory"):is_true()
  t:expect(ran2["on docs"]):is_true()
  t:expect(next(left2), "every leaf's own file is under proofs/"):is_nil()
end)

prova.test("a touched directory holding .prova/ or a Lua helper runs every leaf, and says why", function(t)
  local sb = t:use(sandbox)
  run(sb, "--touched docs/x.md")
  for _, case in ipairs({ { ".prova/", ".prova/ is touched" }, { "helpers", "helpers/ is touched, and holds util.lua" }, { ".", "the package root is touched" } }) do
    local r, ran = run(sb, "--touched " .. case[1])
    t:expect(ran["on a"] and ran["on docs"] and ran["via link"] and ran["other"], case[1]):is_true()
    t:expect(r.stdout, case[1]):contains("--touched: " .. case[2])
    t:expect(r.stdout, case[1]):contains("every selected test runs")
  end
end)

prova.test("a touched path outside the package root is said, never read as nothing touched", function(t)
  local sb = t:use(sandbox)
  local r = run(sb, "--touched ../nowhere.txt")
  t:expect(r.stdout):contains("--touched: 1 path(s) outside the package root")
end)
