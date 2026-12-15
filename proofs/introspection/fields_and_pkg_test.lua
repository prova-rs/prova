--- What a package author asks without opening prova's source: which options a call takes, and how a
--- package finds the files it ships (docs/design/agent-ergonomics.md, round six). Each answer is read
--- the way an author reads it: `prova introspect`, `prova learn`, `prova package lint`.

local D = "docs/design/agent-ergonomics.md#"

local function introspect(filter)
  local r = shell.run({ prova.bin, "introspect", filter }, { merge_stderr = true })
  return r.stdout or "", r.code
end

prova.test("a filter that names an option finds it as <Class>.<field>, with its type and note", {
  covers = D .. "introspect-finds-option-fields",
}, function(t)
  local out, code = introspect("stdin")
  t:expect(code):equals(0)
  t:expect(out, "shell.run's stdin answers by name"):contains("prova.ShellOpts.stdin?: string")
  t:expect(out, "with its note"):contains("feed the program's stdin")
  t:expect(introspect("portable replacement"), "a word only the note holds finds the field")
    :contains("prova.ShellOpts.stdin")
  t:expect(introspect("prova.ShellOpts.merge_stderr"), "the full path answers too")
    :contains("prova.ShellOpts.merge_stderr")
  local whole = introspect("ShellOpts")
  t:expect(whole, "the class answers whole"):contains("prova.ShellOpts{")
  t:expect(whole, "and its fields are not repeated one by one"):never():contains("prova.ShellOpts.stdin")
end)

prova.test("a filter naming a function exactly brings the classes its signature names", {
  covers = D .. "introspect-function-brings-its-shapes",
}, function(t)
  local out = introspect("shell.run")
  t:expect(out):contains("shell.run(command")
  t:expect(out, "its options"):contains("prova.ShellOpts{")
  t:expect(out, "its result"):contains("prova.ShellResult{")
  -- Only an exact name links: a substring keeps its old, narrower answer.
  t:expect(introspect("shell.ru"), "a partial name links nothing"):never():contains("prova.ShellResult{")
end)

prova.test("pkg answers by its own name, and learn teaches it", {
  covers = D .. "package-info-is-discoverable",
}, function(t)
  local out = introspect("pkg")
  t:expect(out):contains("pkg: prova.PackageInfo")
  t:expect(out, "with its dir"):contains("dir: string")
  local learn = shell.run({ prova.bin, "learn", "package-authoring" }, { merge_stderr = true })
  t:expect(learn.code):equals(0)
  t:expect(learn.stdout):contains("pkg.dir")
end)

prova.test("package lint binds pkg.dir as a run does, from any working directory", {
  covers = D .. "lint-loads-like-a-run",
}, function(t)
  local root = t:tempdir()
  local home = root .. "/greet"
  fs.mkdir(home .. "/fixtures")
  fs.write(home .. "/fixtures/greeting.txt", "hello\n")
  -- The package refuses to load unless pkg.dir reaches the fixture it ships beside init.lua.
  fs.write(home .. "/init.lua", [[
local dir = pkg and pkg.dir or "."
local f = io.open(dir .. "/fixtures/greeting.txt")
if not f then error("greet: no fixtures under " .. dir) end
f:close()
return { dir = dir }
]])
  local elsewhere = t:tempdir()
  for _, case in ipairs({
    { cwd = elsewhere, file = home .. "/init.lua", why = "an absolute path from another directory" },
    { cwd = home, file = "init.lua", why = "a relative path from the package's own directory" },
  }) do
    local r = shell.run({ prova.bin, "package", "lint", case.file }, { cwd = case.cwd, merge_stderr = true })
    t:expect(r.code, case.why .. ":\n" .. (r.stdout or "")):equals(0)
    t:expect(r.stdout, case.why):contains("ok ")
  end
end)
