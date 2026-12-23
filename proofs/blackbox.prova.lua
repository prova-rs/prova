--- The smoke of the binary under test: the prova this tree builds (`prova.bin`, provisioned by the
--- manifest's [runner]) is the one the suite judges, and it reads this repository the way a user's
--- prova reads theirs. Every other directory under proofs/ proves a feature; this file proves the
--- subject is there to prove.

prova.test("the binary under test is this tree's build", {
  proves = "a nested proof drives prova.bin, never whichever prova conducts the suite, so the version it reports is the workspace's own",
}, function(t)
  local manifest = fs.read(prova.root .. "/Cargo.toml")
  local version = manifest:match('%[workspace%.package%].-\nversion%s*=%s*"([^"]+)"')
  t:expect(version, "the workspace declares its version"):is_truthy()
  local r = shell.run({ prova.bin, "--version" }, { check = true })
  t:expect(r.stdout, "prova --version"):contains("prova " .. version)
end)

prova.test("the subject finds this repository's manifest in its .prova/ nook", {
  proves = "discovery walks up to the package root and reads .prova/prova.toml there, the layout this repository keeps",
}, function(t)
  local r = shell.run({ prova.bin, "learn", "project" }, { cwd = prova.root .. "/crates", check = true })
  t:expect(r.stdout, "the project card names the manifest it read"):contains(".prova/prova.toml")
end)
