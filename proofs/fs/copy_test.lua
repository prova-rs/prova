--- fs.copy(from, to): one file, bytes and permission bits. Every row drives `prova.bin`, the build under test, since
--- called in the body it would exercise whichever prova conducts the suite.

local function eval(code)
  return shell.run({ prova.bin, "eval", code }, { merge_stderr = true, timeout = "30s" })
end

prova.test("fs.copy keeps an executable one, and the copy runs", {
  proves = "an agent placing a built binary reaches for fs.copy first; a copy that lost its mode bits fails later, as a permission error far from the cause",
  requires = { "sh" },
}, function(t)
  local dir = t:tempdir("copy")
  local tool = dir .. "/tool"
  fs.write(tool, "#!/bin/sh\necho ran \"$0\"\n")
  shell.run({ "chmod", "755", tool }, { check = true })
  fs.write(dir .. "/plain.txt", "plain")
  local copy = dir .. "/made/for/it/tool"
  local r = eval(("fs.copy(%q, %q); fs.copy(%q, %q)"):format(tool, copy, dir .. "/plain.txt", dir .. "/made/plain.txt"))
  t:expect(r.code, r.stdout):equals(0)
  t:expect(fs.read(copy), "the bytes, its parents made"):equals(fs.read(tool))
  local ran = shell.run({ copy }, { merge_stderr = true })
  t:expect(ran.code, ran.stdout):equals(0)
  t:expect(ran.stdout):contains("ran " .. copy)
  t:expect(shell.run({ "test", "-x", dir .. "/made/plain.txt" }).code, "a plain file gains no bit"):equals(1)
end)

prova.test("fs.copy replaces what is there whole, itself included, and leaves nothing beside it", {
  proves = "written in place, a file copied onto itself is emptied before it is read",
}, function(t)
  local dir = t:tempdir("replace")
  fs.write(dir .. "/a", "new")
  fs.write(dir .. "/b", "a longer old file")
  local r = eval(("fs.copy(%q, %q); fs.copy(%q, %q)"):format(dir .. "/a", dir .. "/b", dir .. "/a", dir .. "/a"))
  t:expect(r.code, r.stdout):equals(0)
  t:expect(fs.read(dir .. "/b")):equals("new")
  t:expect(fs.read(dir .. "/a"), "copied onto itself"):equals("new")
  t:expect(#fs.glob(dir, ".*.copy-*"), "no half-made copy stays"):equals(0)
end)

prova.test("fs.copy replaces a link at `to`, and never writes through it", {
  proves = "a placed binary is often a link to the last one: writing through it would change the old build's own file",
}, function(t)
  local dir = t:tempdir("link")
  fs.write(dir .. "/new", "new")
  fs.write(dir .. "/old", "old")
  shell.run({ "ln", "-s", dir .. "/old", dir .. "/placed" }, { check = true })
  local r = eval(("fs.copy(%q, %q)"):format(dir .. "/new", dir .. "/placed"))
  t:expect(r.code, r.stdout):equals(0)
  t:expect(fs.read(dir .. "/placed")):equals("new")
  t:expect(fs.read(dir .. "/old"), "what the link named"):equals("old")
end)

prova.test("fs.copy's refusal names the path and what to do instead", {
  proves = "each refusal is a teaching: an absent source, a directory given as either end",
}, function(t)
  local dir = t:tempdir("refused")
  fs.write(dir .. "/a", "x")
  fs.mkdir(dir .. "/d")
  local absent = eval(("fs.copy(%q, %q)"):format(dir .. "/nope", dir .. "/b"))
  t:expect(absent.code ~= 0, absent.stdout):is_true()
  t:expect(absent.stdout):contains(dir .. "/nope doesn't exist")
  local tree = eval(("fs.copy(%q, %q)"):format(dir .. "/d", dir .. "/b"))
  t:expect(tree.stdout):contains("copies one file")
  t:expect(tree.stdout, "and how to copy a tree"):contains("fs.glob")
  local into = eval(("fs.copy(%q, %q)"):format(dir .. "/a", dir .. "/d"))
  t:expect(into.stdout, "never guessed as the file inside it"):contains("name the file to write, e.g. " .. dir .. "/d/a")
  t:expect(fs.exists(dir .. "/b") or fs.exists(dir .. "/d/a"), "nothing was written"):is_false()
end)

prova.test("fs.copy is found where an agent looks: introspect names it with its contract", {}, function(t)
  local r = shell.run({ prova.bin, "introspect", "fs.copy" }, { merge_stderr = true, timeout = "30s" })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("permission bits")
end)
