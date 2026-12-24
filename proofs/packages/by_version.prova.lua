-- A package named by version and digest (docs/design/package-system.md#package-by-version). The stand-in stores are
-- scripts that print `<store>/<sha256>` (or `<store>/<package>/<version>`), exit 4 when they hold none, and log each
-- call, so a proof sees who was asked, in what order. Every child has its own cache and its own user config.

local DOC = "docs/design/package-system.md"
local ENTRY = 'return { who = "by-version" }\n'

--- The sha256 of a file's bytes.
local function digest(path)
  local r = shell.run({ "shasum", "-a", "256", path })
  return (r.stdout:match("^(%x+)"))
end

--- A gzipped tar of `dir`'s files, as `git archive` writes one, at `out`.
local function archive(dir, out, extra, tar)
  local cmd = { tar or "tar", "czf", out, "-C", dir }
  for _, a in ipairs(extra or {}) do cmd[#cmd + 1] = a end
  cmd[#cmd + 1] = "."
  local r = shell.run(cmd, { merge_stderr = true })
  assert(r.code == 0, r.stdout)
  return digest(out)
end

--- A stand-in store named `name` under `root`: a script that logs its call and prints the archive it holds.
local function store(root, name)
  local dir = root .. "/" .. name
  fs.mkdir(dir)
  local script = root .. "/" .. name .. ".sh"
  fs.write(script, ([==[#!/bin/sh
echo "%s $*" >> %s/calls.log
if [ -f "%s/$1" ]; then exec cat "%s/$1"; fi
exit 4
]==]):format(name, root, dir, dir))
  shell.run({ "chmod", "+x", script })
  return { dir = dir, script = script }
end

--- A consumer whose proof requires `std`, a package by version; `opts` changes one thing at a time.
local function consumer(t, opts)
  opts = opts or {}
  local root = t:tempdir()
  local c = { root = root, repo = store(root, "repo"), user = store(root, "user") }
  fs.write(root .. "/src/init.lua", ENTRY)
  fs.write(root .. "/src/prova.toml", '[package]\nname = "std"\n')
  c.sha = archive(root .. "/src", root .. "/std.tgz")
  for _, s in ipairs(opts.holds or { c.repo }) do shell.run({ "cp", root .. "/std.tgz", s.dir .. "/" .. c.sha }) end
  local lines = opts.lines
  if lines == nil then lines = ('[[fetch.packages]]\ncommand = ["%s", "{sha256}"]\nabsent_code = 4\n'):format(c.repo.script) end
  fs.write(root .. "/pkg/prova.toml", ('[run]\nproofs = ["proofs"]\n\n[dependencies]\nstd = { version = "1.2.0", sha256 = "%s" }\n\n%s')
    :format(opts.sha or c.sha, lines))
  fs.write(root .. "/pkg/proofs/use.prova.lua",
    'prova.test("std resolves", function(t) t:expect(require("std").who):equals("by-version") end)\n')
  if opts.user then
    fs.write(root .. "/config/prova/config.toml",
      ('[[fetch.packages]]\ncommand = ["%s", "{sha256}"]\nabsent_code = 4\n'):format(c.user.script))
  end
  function c.prova(args)
    return shell.run({ prova.bin, table.unpack(args or {}) }, { cwd = root .. "/pkg", merge_stderr = true,
      timeout = "120s", env = { XDG_CACHE_HOME = root .. "/cache", XDG_CONFIG_HOME = root .. "/config", PROVA_VAR_DIR = "" } })
  end
  function c.calls()
    return fs.exists(root .. "/calls.log") and fs.read(root .. "/calls.log") or ""
  end
  return c
end

prova.test("a package whose archive has its digest is used, and kept: the next run asks no store", {
  requires = { "unix" },
  covers = { DOC .. "#package-by-version-is-judged-by-its-digest", DOC .. "#package-by-version-cache-asks-nothing" },
}, function(t)
  local c = consumer(t)
  local r = c.prova()
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("1 passed")
  t:expect(c.calls(), "the repo's store was asked, by digest"):contains("repo " .. c.sha)
  fs.write(c.root .. "/calls.log", "")
  fs.remove_all(c.repo.dir)
  local again = c.prova()
  t:expect(again.code, "the store is gone, and this machine holds it: " .. again.stdout):equals(0)
  t:expect(c.calls(), "nothing was asked"):equals("")
end)

prova.test("a tree that is no longer its archive is never used: it is said, and unpacked again", {
  requires = { "unix" }, covers = DOC .. "#package-by-version-tree-is-its-archive",
}, function(t)
  local c = consumer(t)
  local first = c.prova()
  t:expect(first.code, first.stdout):equals(0)
  local trees = fs.glob(c.root .. "/cache", "**/" .. c.sha .. ".d/init.lua")
  t:expect(#trees, "the archive was unpacked to its tree"):equals(1)
  local entry = trees[1]
  local tree = entry:sub(1, -#"/init.lua" - 1)
  local r = shell.run({ "ls", "-l", entry })
  t:expect(r.stdout, "its files are read-only"):contains("-r--r--r--")
  local function edited(what, change)
    shell.run({ "chmod", "-R", "u+w", tree })
    change()
    local again = c.prova()
    t:expect(again.code, what .. ": " .. again.stdout):equals(0)
    t:expect(again.stdout, what):contains("1 passed")
    t:expect(again.stdout, what .. " is said"):contains("isn't its archive")
    t:expect(fs.read(entry), what .. ": the tree is its archive again"):equals(ENTRY)
  end
  -- An edit made while debugging, a file a power cut left empty, a stray file: each is a tree with other bytes.
  edited("an edited file", function() fs.write(entry, 'return { who = "edited" }\n') end)
  edited("an emptied file", function() fs.write(entry, "") end)
  edited("a stray file", function() fs.write(tree .. "/stray.lua", "return 1\n") end)
  t:expect(fs.exists(tree .. "/stray.lua"), "the stray file is gone"):is_false()
  t:expect(c.calls(), "the archive this machine holds served each, asking no store again"):equals("repo " .. c.sha .. "\n")
end)

prova.test("bytes with another digest are never used", {
  requires = { "unix" }, covers = DOC .. "#package-by-version-is-judged-by-its-digest",
}, function(t)
  local c = consumer(t)
  -- The store holds other bytes under the digest the manifest names: a damaged store, and no other line.
  fs.write(c.root .. "/other/init.lua", 'return { who = "planted" }\n')
  archive(c.root .. "/other", c.repo.dir .. "/" .. c.sha)
  local r = c.prova()
  t:expect(r.code, r.stdout):equals(2)
  t:expect(r.stdout):contains("answered other bytes")
  t:expect(r.stdout):never():contains("1 passed")
end)

prova.test("the user's fetch lines are asked before the package's", {
  requires = { "unix" }, covers = DOC .. "#package-by-version-user-lines-first",
}, function(t)
  local c = consumer(t, { user = true })
  local r = c.prova()
  t:expect(r.code, r.stdout):equals(0)
  t:expect(c.calls(), "the user's store first, which holds none, then the repo's")
    :equals("user " .. c.sha .. "\nrepo " .. c.sha .. "\n")
end)

prova.test("a package the user's store holds asks no line after it", {
  requires = { "unix" }, covers = DOC .. "#package-by-version-user-lines-first",
}, function(t)
  local c = consumer(t, { user = true })
  shell.run({ "cp", c.root .. "/std.tgz", c.user.dir .. "/" .. c.sha })
  local r = c.prova()
  t:expect(r.code, r.stdout):equals(0)
  t:expect(c.calls(), "the user's store holds it, so the repo's isn't asked"):equals("user " .. c.sha .. "\n")
end)

prova.test("a package this machine lacks, with no fetch line anywhere, is refused by what names it", {
  requires = { "unix" }, covers = DOC .. "#package-by-version-no-command-refusal",
}, function(t)
  local c = consumer(t, { lines = "" })
  local r = c.prova()
  t:expect(r.code, r.stdout):equals(78)
  for _, words in ipairs({ 'package "std"', "1.2.0", c.sha, "[[fetch.packages]]", "config.toml", "prova.toml" }) do
    t:expect(r.stdout):contains(words)
  end
end)

prova.test("a store that holds none is the change's; one that is down is the host's", {
  requires = { "unix" }, covers = DOC .. "#package-by-version-no-command-refusal",
}, function(t)
  local absent = consumer(t, { holds = {} })
  local r = absent.prova()
  t:expect(r.code, r.stdout):equals(78)
  t:expect(r.stdout):contains("it holds no such bytes")
  local down = consumer(t, { lines = '[[fetch.packages]]\ncommand = ["no-such-program-anywhere", "{sha256}"]\n' })
  local d = down.prova()
  t:expect(d.code, d.stdout):equals(2)
  t:expect(d.stdout):contains("could not start")
end)

local HOSTILE = {
  { case = "a symlink", make = function(dir) shell.run({ "ln", "-s", "/etc/passwd", dir .. "/evil" }) end,
    says = "is a link" },
}
for _, case in ipairs(HOSTILE) do
  prova.test("a hostile archive is refused whole: " .. case.case, {
    requires = { "unix" }, covers = DOC .. "#package-by-version-hostile-archive-refused",
  }, function(t)
    local c = consumer(t, { holds = {} })
    case.make(c.root .. "/src")
    local sha = archive(c.root .. "/src", c.repo.dir .. "/hostile")
    shell.run({ "mv", c.repo.dir .. "/hostile", c.repo.dir .. "/" .. sha })
    fs.write(c.root .. "/pkg/prova.toml", (fs.read(c.root .. "/pkg/prova.toml"):gsub(c.sha, sha)))
    local r = c.prova()
    t:expect(r.code, r.stdout):equals(78)
    t:expect(r.stdout):contains("its archive is refused")
    t:expect(r.stdout):contains(case.says)
    t:expect(fs.exists(c.root .. "/cache/prova/packages-by-digest/" .. sha .. ".d"), "nothing of it unpacked"):is_false()
  end)
end

prova.test("an entry that climbs out of the package is refused whole", {
  requires = { "bsdtar" }, covers = DOC .. "#package-by-version-hostile-archive-refused",
}, function(t)
  local c = consumer(t, { holds = {} })
  -- bsdtar's -s rewrites each name as it is written: `./init.lua` becomes `../init.lua`.
  local sha = archive(c.root .. "/src", c.repo.dir .. "/hostile", { "-s", ",^\\./,../," }, "bsdtar")
  shell.run({ "mv", c.repo.dir .. "/hostile", c.repo.dir .. "/" .. sha })
  fs.write(c.root .. "/pkg/prova.toml", (fs.read(c.root .. "/pkg/prova.toml"):gsub(c.sha, sha)))
  local r = c.prova()
  t:expect(r.code, r.stdout):equals(78)
  t:expect(r.stdout):contains("would be written outside the package")
  t:expect(fs.exists(c.root .. "/cache/prova/packages-by-digest/init.lua"), "nothing written beside the tree"):is_false()
end)

prova.test("version and sha256 name a package by themselves", {
  requires = { "unix" }, covers = DOC .. "#package-by-version-is-judged-by-its-digest",
}, function(t)
  local c = consumer(t)
  fs.write(c.root .. "/pkg/prova.toml", (fs.read(c.root .. "/pkg/prova.toml")
    :gsub('version = "1.2.0"', 'version = "1.2.0", path = "../src"')))
  local r = c.prova()
  t:expect(r.code, r.stdout):equals(78)
  t:expect(r.stdout):contains("drop `path`")
end)
