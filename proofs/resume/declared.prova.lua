--- Each leaf says what its verdict reads (docs/plans/resume.md#phase-2, "Declared or live"): it
--- declares `inputs`, or says it is live and why, `inputs = { live = "<why>" }`. A live leaf reads
--- something no glob can name (it boots a system, reads the clock or the network), so it is never
--- carried, even under a group that declares inputs. The listing says each leaf's declaration,
--- `declared`, `live` or `undeclared`, so a standards rule can count the undeclared ones.

local sandbox = prova.fixture("declared-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg = root .. "/pkg"
  local counts = root .. "/counts"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(pkg .. "/src")
  fs.mkdir(counts)
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/src/a.txt", "alpha\n")
  fs.write(pkg .. "/proofs/widget_test.lua", string.format([[
local function bump(name)
  local path = %q .. "/" .. name
  local n = fs.exists(path) and tonumber(fs.read(path)) or 0
  fs.write(path, tostring(n + 1))
end

prova.group("reads src", { inputs = { "src/a.txt" } }, function(g)
  g:test("keyed", function(t) bump("keyed"); t:expect(1):equals(1) end)
  g:test("booted", { inputs = { live = "it boots the daemon" } }, function(t)
    bump("booted"); t:expect(1):equals(1)
  end)
end)
prova.group("a live group", { inputs = { live = "it reads the network" } }, function(g)
  g:test("inside", function(t) bump("inside"); t:expect(1):equals(1) end)
end)
prova.test("plain", function(t) bump("plain"); t:expect(1):equals(1) end)
]], counts))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  return { pkg = pkg, counts = counts }
end)

local function run(pkg, args)
  return shell.run(prova.bin .. " " .. (args or ""), {
    cwd = pkg,
    env = { PROVA_VAR_DIR = "" },
    merge_stderr = true,
  })
end

local function count(sb, name)
  local path = sb.counts .. "/" .. name
  return fs.exists(path) and tonumber(fs.read(path)) or 0
end

--- The listing's rows by the leaf's last path segment.
local function rows(sb)
  local r = shell.run(prova.bin .. " --list --format json", { cwd = sb.pkg, env = { PROVA_VAR_DIR = "" } })
  local by = {}
  for _, n in ipairs(json.decode(r.stdout).nodes) do
    by[n.path:match("([^›]+)$"):gsub("^%s+", "")] = n
  end
  return by, r
end

prova.test("the listing says each leaf's declaration: declared, live with its why, or undeclared", function(t)
  local sb = t:use(sandbox)
  local by, r = rows(sb)
  t:expect(r.code, r.stderr):equals(0)
  t:expect(by.keyed and by.keyed.inputs, "a leaf under a declaring group"):equals("declared")
  t:expect(by.booted and by.booted.inputs, "its own live beats the group's globs"):equals("live")
  t:expect(by.booted and by.booted.live):equals("it boots the daemon")
  t:expect(by.inside and by.inside.inputs, "a live group's leaf is live"):equals("live")
  t:expect(by.inside and by.inside.live):equals("it reads the network")
  t:expect(by.plain and by.plain.inputs, "nothing said"):equals("undeclared")
end)

prova.test("a live leaf is never carried, even under a group that declares inputs", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  t:expect(run(sb.pkg).code):equals(0)
  local r = run(sb.pkg, "--reuse")
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "only the declared leaf is keyed"):contains("--reuse: 1 of 1 input-declared leaves carried forward")
  t:expect(count(sb, "keyed"), "the declared leaf carried"):equals(1)
  t:expect(count(sb, "booted"), "the live leaf ran again"):equals(2)
  t:expect(count(sb, "inside"), "the live group's leaf ran again"):equals(2)
end)

prova.test("a bare `inputs = \"live\"` is refused: live says why", function(t)
  local sb = t:use(sandbox)
  fs.write(sb.pkg .. "/proofs/widget_test.lua",
    'prova.test("x", { inputs = "live" }, function(t) t:expect(1):equals(1) end)\n')
  local r = run(sb.pkg)
  t:expect(r.code, r.stdout):never():equals(0)
  t:expect(r.stdout):contains('inputs = { live = "')
end)
