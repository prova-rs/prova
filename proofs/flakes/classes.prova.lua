--- A flake named by its class (`prova flakes`), black-box: once a flake's fix shows what it was, its class is
--- appended to the same ledger, beside the event, so a reader counting flakes by class (a review node's tally of
--- "asked, answered yes, then flaked in this class") reads it by name. The ledger stays append-only, and a classed row
--- never counts as a flake.

local sandbox = prova.fixture("flake-classes-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg = root .. "/pkg"
  fs.mkdir(pkg .. "/proofs")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/proofs/widget_test.lua", string.format([[
local path = %q
prova.test("flaky", function(t)
  local n = fs.exists(path) and tonumber(fs.read(path)) or 0
  fs.write(path, tostring(n + 1))
  t:expect(n >= 1, "red on its first execution only"):is_true()
end)
]], root .. "/count"))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  return { pkg = pkg }
end)

local function prova_in(pkg, args)
  local cmd = { prova.bin }
  for _, a in ipairs(args) do
    cmd[#cmd + 1] = a
  end
  return shell.run(cmd, { cwd = pkg, env = { PROVA_VAR_DIR = "" }, merge_stderr = true })
end

--- The ledger's flake and classed rows, read by kind: it carries seen rows too (seen_red.prova.lua).
local function rows(pkg)
  local out = {}
  for line in fs.read(pkg .. "/.prova/var/flakes.jsonl"):gmatch("[^\n]+") do
    local row = json.decode(line)
    if row.kind ~= "seen" then
      out[#out + 1] = row
    end
  end
  return out
end

prova.test("a flake is named by its class, refused by name otherwise, and listed and filtered by it", {
  proves = "ergon:E/prova-ledger-event-not-time-class (G m/43862): the flake ledger carries a class per flake, event-not-time among them, so a review node's tally counts flakes by class",
}, function(t)
  local sb = t:use(sandbox)
  prova_in(sb.pkg, {})
  prova_in(sb.pkg, { "--flakes=warn" })
  local event = rows(sb.pkg)[1]
  t:expect(event.kind, "a real flake, from two runs on one tree"):equals("flake")

  local listed = prova_in(sb.pkg, { "flakes" })
  t:expect(listed.code, listed.stdout):equals(0)
  t:expect(listed.stdout, "listed by its test and failed run, unclassed"):contains(event.failed_run)
  t:expect(listed.stdout):contains("[unclassed]")

  local unknown = prova_in(sb.pkg, { "flakes", "class", event.test, event.failed_run, "load", "--why", "x" })
  t:expect(unknown.code):never():equals(0)
  t:expect(unknown.stdout, "an unknown class is refused, naming the classes"):contains("event-not-time")
  local absent = prova_in(sb.pkg, { "flakes", "class", event.test, "run-0", "event-not-time", "--why", "x" })
  t:expect(absent.code):never():equals(0)
  t:expect(absent.stdout, "a flake the ledger doesn't hold is refused"):contains("holds no flake")
  local bare = prova_in(sb.pkg, { "flakes", "class", event.test, event.failed_run, "event-not-time" })
  t:expect(bare.code):never():equals(0)
  t:expect(bare.stdout, "a class says what showed it"):contains("--why")

  local named = prova_in(sb.pkg, {
    "flakes", "class", event.test, event.failed_run, "event-not-time", "--why", "asserted before its write landed",
  })
  t:expect(named.code, named.stdout):equals(0)
  local all = rows(sb.pkg)
  t:expect(#all, "appended, never rewritten"):equals(2)
  t:expect(all[2].kind, "a classed row is no flake"):equals("classed")
  t:expect(all[2].class):equals("event-not-time")

  local by = prova_in(sb.pkg, { "flakes", "--class", "event-not-time", "--json" })
  local line = json.decode((by.stdout:gsub("%s+$", "")))
  t:expect(line.class):equals("event-not-time")
  t:expect(line.why):equals("asserted before its write landed")
  local none = prova_in(sb.pkg, { "flakes", "--class", "unclassed" })
  t:expect(none.stdout, "nothing left unclassed"):contains("no flakes of class unclassed")
end)
