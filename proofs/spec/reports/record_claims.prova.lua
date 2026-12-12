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
end)
