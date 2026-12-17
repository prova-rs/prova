--- `prova package lint` judges a package's `[requires] prova` floor against the core APIs its Lua calls:
--- a floor below the release that first shipped one of them is a package that fails on a prova it says
--- it supports, so lint fails it and names the API and the floor to write.

local function package(t, floor, init, proof)
  local home = t:tempdir("pkg") .. "/copier"
  fs.mkdir(home .. "/proofs")
  local toml = '[package]\nname = "copier"\n'
  if floor then toml = toml .. '\n[requires]\nprova = "' .. floor .. '"\n' end
  fs.write(home .. "/prova.toml", toml)
  fs.write(home .. "/init.lua", init or "local M = {}\nreturn M\n")
  if proof then fs.write(home .. "/proofs/copy_test.lua", proof) end
  return home
end

local COPIES = "local M = {}\nfunction M.copy(a, b) return fs.copy(a, b) end\nreturn M\n"

local function lint(home)
  return shell.run({ prova.bin, "package", "lint", home .. "/init.lua" }, { cwd = home, merge_stderr = true, check = false })
end

prova.test("a floor below an API the package calls fails, naming the API and the floor", {
  proves = "fs.copy first shipped in 0.30.27; a package that calls it and admits 0.30.10 is refused",
}, function(t)
  local r = lint(package(t, ">= 0.30.10", COPIES))
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):contains("fs.copy first shipped in 0.30.27")
  t:expect(r.stdout):contains("raise the floor to `>= 0.30.27`")
end)

prova.test("a floor at the API's release passes", {
  proves = "the check refuses only a floor that is really too low",
}, function(t)
  local r = lint(package(t, ">= 0.30.27", COPIES))
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):never():contains("floor")
end)

prova.test("a call in the package's own proofs counts", {
  proves = "the floor covers what the package's proofs call too, not only init.lua",
}, function(t)
  local proof = 'prova.test("c", {}, function(t) fs.copy("a", "b") end)\n'
  local r = lint(package(t, ">= 0.30.10", nil, proof))
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):contains("fs.copy")
end)

prova.test("a package with no floor is told the one to write", {
  proves = "no [requires] prova warns with the floor its calls need, and does not fail",
}, function(t)
  local r = lint(package(t, nil, COPIES))
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains('so say `prova = ">= 0.30.27"`')
end)

prova.test("an API named only in a string or a comment is no call", {
  proves = "lint never fails a floor over a name the package only mentions",
}, function(t)
  local init = "-- wraps fs.copy\nlocal M = {}\nfunction M.copy() error('use fs.copy instead') end\nreturn M\n"
  local r = lint(package(t, ">= 0.30.10", init))
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):never():contains("floor")
end)

prova.test("a module the package rebinds is its own, and lint says so", {
  proves = "a package's own `fs` is never judged against core's since rows",
}, function(t)
  local init = "local fs = { copy = function(a, b) return a, b end }\nlocal M = {}\nfunction M.copy(a, b) return fs.copy(a, b) end\nreturn M\n"
  local r = lint(package(t, ">= 0.30.10", init))
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("`fs` is rebound in the package")
end)

prova.test("a range with no lower bound is told the floor to add, once", {
  proves = "`< 0.31` admits any prova: lint names the lower bound to write, in one finding",
}, function(t)
  local init = "local M = {}\nfunction M.copy(a, b) return fs.copy(a, b) end\nfunction M.glob(p) return fs.glob(p) end\nreturn M\n"
  local r = lint(package(t, "< 0.31", init))
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):contains("names no lower bound")
  local _, n = r.stdout:gsub("floor:", "")
  t:expect(n, r.stdout):equals(1)
end)
