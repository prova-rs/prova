prova.test("shell.run with a cwd that is not there names the cwd, never the PATH", {
  proves = "the OS's NotFound for a missing working directory is said as that, not as a missing program",
}, function(t)
  local ok, err = pcall(shell.run, { "ls" }, { cwd = t:tempdir() .. "/not-made" })
  t:expect(ok):is_false()
  t:expect(tostring(err)):contains("not-made` is not a directory")
  t:expect(tostring(err)):never():contains("PATH")
  local ok2, err2 = pcall(shell.run, { "prova-no-such-program-xyz" })
  t:expect(ok2):is_false()
  t:expect(tostring(err2), "a missing program still says PATH"):contains("is it installed and on PATH?")
end)
