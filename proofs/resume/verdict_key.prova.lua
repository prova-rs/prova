--- The verdict key (docs/plans/resume.md#phase-2-as-built-2026-10-29, "The verdict key"), black-box through `prova.bin --reuse`:
--- each part a carried verdict depends on, moved alone, executes the leaf again, and what only says
--- where a build is put moves nothing.
---
--- The sandbox is a git-tracked package beside a path package `kit`, kept outside it. Its one leaf
--- declares `inputs = { "src/a.txt", "env:FLAVOR" }` and counts its executions in a file outside
--- the repository, so a carried verdict is SEEN not to run.

local sandbox = prova.fixture("verdict-key-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg, counts, kit = root .. "/pkg", root .. "/counts", root .. "/kit"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(pkg .. "/src")
  fs.mkdir(counts)
  fs.mkdir(kit)
  fs.write(kit .. "/init.lua", "return { rule = 1 }\n")
  fs.write(kit .. "/prova.toml", '[package]\nname = "kit"\n')
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[dependencies]\nkit = { path = "../kit" }\n')
  fs.write(pkg .. "/src/a.txt", "alpha\n")
  fs.write(pkg .. "/proofs/widget.prova.lua", string.format([[
prova.test("keyed", { inputs = { "src/a.txt", "env:FLAVOR" } }, function(t)
  local path = %q .. "/keyed"
  local n = fs.exists(path) and tonumber(fs.read(path)) or 0
  fs.write(path, tostring(n + 1))
  t:expect(fs.read(prova.root .. "/src/a.txt")):contains("alpha")
end)
]], counts))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  return { root = root, pkg = pkg, counts = counts, kit = kit }
end)

local function count(sb)
  local path = sb.counts .. "/keyed"
  return fs.exists(path) and tonumber(fs.read(path)) or 0
end

--- `prova --reuse` in the package, with `env` over a fixed base: every run sets each variable the
--- rows move, so only the one a row changes differs.
local function reuse(sb, env)
  local e = { PROVA_VAR_DIR = "", PROVA_HORAI = "0", FLAVOR = "a", RUSTFLAGS = "", CARGO_TARGET_DIR = sb.root .. "/t1" }
  for k, v in pairs(env or {}) do e[k] = v end
  return shell.run(prova.bin .. " --reuse", { cwd = sb.pkg, env = e, merge_stderr = true })
end

--- The leaf runs once, then is carried by a run that changes nothing.
local function seeded(t, sb)
  t:expect(reuse(sb).code):equals(0)
  local same = reuse(sb)
  t:expect(same.stdout, "the same parts carry it:\n" .. same.stdout):contains("1 reused (inputs unchanged)")
  t:expect(count(sb)):equals(1)
end

prova.test("a variable the leaf names keys it: another value executes it again", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  seeded(t, sb)
  t:expect(reuse(sb, { FLAVOR = "b" }).code):equals(0)
  t:expect(count(sb), "FLAVOR=b is another key"):equals(2)
end)

prova.test("what cargo reads from the environment keys it, and where a build is put does not", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  seeded(t, sb)
  local moved = reuse(sb, { CARGO_TARGET_DIR = sb.root .. "/t2", CARGO_BUILD_JOBS = "3" })
  t:expect(moved.stdout, "another target dir and jobs carry it"):contains("1 reused (inputs unchanged)")
  t:expect(count(sb)):equals(1)
  t:expect(reuse(sb, { RUSTFLAGS = "-Dwarnings" }).code):equals(0)
  t:expect(count(sb), "RUSTFLAGS is another key"):equals(2)
end)

--- A `rustc` on PATH answers -vV with a commit hash read from a file: the toolchain keys every
--- declared leaf, though this one names no tools and no cargo dep-info.
prova.test("another toolchain executes a leaf that declares no tools", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  local bin, hash = sb.root .. "/bin", sb.root .. "/hash"
  fs.mkdir(bin)
  fs.write(hash, "aaaa\n")
  fs.write(bin .. "/rustc", string.format('#!/bin/sh\nprintf "rustc 9.9.9\\ncommit-hash: %%s\\n" "$(cat %s)"\n', hash))
  shell.run({ "chmod", "+x", bin .. "/rustc" }, { check = true })
  local path = bin .. ":" .. (os.getenv("PATH") or "")
  t:expect(reuse(sb, { PATH = path }).code):equals(0)
  t:expect(reuse(sb, { PATH = path }).stdout, "the same toolchain carries it"):contains("1 reused (inputs unchanged)")
  t:expect(count(sb)):equals(1)
  fs.write(hash, "bbbb\n")
  t:expect(reuse(sb, { PATH = path }).code):equals(0)
  t:expect(count(sb), "another rustc -vV is another key"):equals(2)
end)

prova.test("a package that moves executes the leaf again, though its inputs did not", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  seeded(t, sb)
  fs.write(sb.kit .. "/init.lua", "return { rule = 2 }\n")
  t:expect(reuse(sb).code):equals(0)
  t:expect(count(sb), "a changed rule reruns"):equals(2)
end)

prova.test("a misspelled `env:` entry is refused, never keyed on a name nothing sets", function(t)
  local dir = t:tempdir()
  fs.write(dir .. "/bad.prova.lua", 'prova.test("x", { inputs = { "src/a", "env:RUST-FLAGS" } }, function(t) end)\n')
  local r = shell.run({ prova.bin, dir .. "/bad.prova.lua" }, { cwd = dir, merge_stderr = true })
  t:expect(r.code ~= 0, r.stdout):is_true()
  t:expect(r.stdout, "names it and teaches the form"):contains("`env:RUST-FLAGS` names no variable")
end)
