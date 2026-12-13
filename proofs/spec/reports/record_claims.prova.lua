-- The run record says each claim's verdict (R m/83596; ergon:E/record-claims): a leaf tagged `claim:<id>` speaks for
-- that claim, and the record's `claims` says what the claim came to, so a reader that judges claims (Herald's verdict
-- facts) reads one field, never every leaf's tags. Driven through prova.bin, the subject, and read the way its reader
-- reads it: the record's JSON on disk.

--- A package of five claims, each spoken for by its own leaves, run by the subject; its record, and the run.
local function run(t, args)
  local root = t:tempdir()
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/claims.prova.lua", [[
prova.test("one", { tags = { "claim:all/pass" } }, function(t) end)
prova.test("two", { tags = { "claim:all/pass", "claim:one/red" } }, function(t) end)
prova.test("three", { tags = { "claim:one/red" } }, function(t) error("planted red") end)
prova.test("four", { tags = { "claim:held/open" }, promises = "not yet" }, function(t) error("open") end)
prova.test("five", { tags = { "claim:part/skipped" } }, function(t) end)
prova.test("six", { tags = { "claim:part/skipped" }, requires = { "no-such-tool-anywhere" } }, function(t) end)
prova.test("seven", { tags = { "claim:env/outage" } }, function(t) prova.infra("registry unreachable") end)
prova.test("untagged", function(t) end)
]])
  local r = shell.run({ prova.bin, table.unpack(args or {}) }, { cwd = root, merge_stderr = true, timeout = "120s",
    env = { GITHUB_EVENT_NAME = "", GITHUB_SHA = "" } })
  return json.decode(fs.read(root .. "/.prova/var/last-run.json")), r
end

prova.test("the run record says each claim's verdict, worst leaf first, naming the leaves that decided it", function(t)
  local rec, r = run(t)
  local claims = rec.claims
  t:expect(claims, "the record has claims:\n" .. r.stdout):never():is_nil()
  t:expect(claims["all/pass"].verdict, "every leaf passed"):equals("proven")
  t:expect(#claims["all/pass"].proofs, "both leaves spoke for it"):equals(2)
  t:expect(claims["one/red"].verdict, "one red leaf makes it red"):equals("red")
  t:expect(claims["one/red"].red[1], "naming the red leaf"):contains("three")
  t:expect(claims["held/open"].verdict, "an open promise is never proven"):equals("promised")
  t:expect(claims["part/skipped"].verdict, "a skipped leaf leaves it unjudged, never proven"):equals("unjudged")
  t:expect(claims["part/skipped"].unjudged[1], "naming the leaf that never ran"):contains("six")
  t:expect(rec.claims_narrowed, "a whole run is not narrowed"):is_nil()
  t:expect(json.encode(rec.claims_not_run), "it held no claim back, and says so"):equals("{}")
  -- H's should infra-leaf-is-not-red: a prova.infra failure is the environment's, so the claim is unjudged, never red.
  t:expect(claims["env/outage"].verdict, "an infra failure leaves it unjudged"):equals("unjudged")
  t:expect(claims["env/outage"].infra[1], "named apart as infra"):contains("seven")
  t:expect(claims["env/outage"].red, "and it is never why the claim is red"):is_nil()
  local count = 0
  for _ in pairs(claims) do count = count + 1 end
  t:expect(count, "only tagged claims, and an untagged leaf speaks for none"):equals(5)
end)

prova.test("a selected run's claims say they are narrowed", function(t)
  local rec = run(t, { "-k", "one" })
  t:expect(rec.claims_narrowed, "the selection left leaves out"):equals(true)
  t:expect(rec.claims["all/pass"].verdict, "honest for what ran"):equals("proven")
  t:expect(#rec.claims_not_run["all/pass"], "and the one leaf of it that didn't run is named"):equals(1)
  t:expect(rec.claims_not_run["all/pass"][1], "by its key"):equals("claims.prova › two")
  t:expect(rec.claims["one/red"], "a claim with no leaf in the run has no verdict"):is_nil()
  t:expect(#rec.claims_not_run["one/red"], "and is named with every leaf it has"):equals(2)
end)

--- A lane as a gate has one: its own tags leave a class out, and a switch holds another back. Two suites, because the
--- run's account is joined from each suite's: `both/suites` has a held leaf in either.
prova.test_each("a claim held back by a switch or by the profile's own tags is named, with its leaves: {case}", {
  { case = "one worker", jobs = "1" },
  { case = "a worker for each suite", jobs = "2" },
}, function(t, case)
  local root = t:tempdir()
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["a", "b"]\n\n[profiles.gate]\ntags = ["!quarantine"]\n')
  fs.mkdir(root .. "/a")
  fs.mkdir(root .. "/b")
  fs.write(root .. "/a/one.prova.lua", [[
prova.test("runs", { tags = { "claim:all/ran", "claim:half/held" } }, function(t) end)
prova.test("flaky", { tags = { "claim:half/held", "quarantine" } }, function(t) end)
prova.group("sweep", { switch = "sweep", tags = { "claim:whole/held" } }, function(g)
  g:test("every repository", function(t) end)
end)
prova.test("here", { tags = { "claim:both/suites", "quarantine" } }, function(t) end)
prova.test("speaks for none", { tags = { "quarantine" } }, function(t) end)
]])
  fs.write(root .. "/b/two.prova.lua", [[
prova.test("there", { tags = { "claim:both/suites", "quarantine" } }, function(t) end)
]])
  fs.write(root .. "/a/suite.lua", "")
  fs.write(root .. "/b/suite.lua", "")
  local r = shell.run({ prova.bin, "run", "gate", "-j", case.jobs }, { cwd = root, merge_stderr = true, timeout = "120s",
    env = { GITHUB_EVENT_NAME = "", GITHUB_SHA = "" } })
  t:expect(r.code, r.stdout):equals(0)
  local rec = json.decode(fs.read(root .. "/.prova/var/last-run.json"))
  local held = rec.claims_not_run
  t:expect(held["whole/held"] and #held["whole/held"], "the switch's, tagged on its group"):equals(1)
  t:expect(held["whole/held"][1], "by its key"):contains("every repository")
  t:expect(rec.claims["whole/held"], "with no verdict beside it"):is_nil()
  t:expect(rec.claims["half/held"].verdict, "the leaf that ran passed"):equals("proven")
  t:expect(held["half/held"][1], "and the one the profile left out is named"):contains("flaky")
  t:expect(#held["both/suites"], "both suites' leaves"):equals(2)
  t:expect(held["all/ran"], "a claim with every leaf in the run is not here"):is_nil()
  local count = 0
  for _ in pairs(held) do count = count + 1 end
  t:expect(count, "and an untagged leaf names none"):equals(3)
end)
