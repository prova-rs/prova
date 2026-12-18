--- Never seen red (docs/design/agent-ergonomics.md#never-seen-red), black-box: a test this run ran that has never
--- failed by its own assertion has never shown it can catch a broken system, so it fails a run that is otherwise green,
--- named in the output, in `last-run.json` (`never_seen_red`) and in the MCP run answer; `--never-seen-red=warn`
--- (MCP `never_seen_red = "warn"`) names it without failing. A falsify run judges mutants and is never failed by it.
--- A test first seen passing is new only while it is being written: the branch changed its file since it left the
--- default branch (committed or not; with no default branch known, since the last commit), on a ledger that already
--- holds seen rows, and its name is new to that file. A test the default branch holds, that a narrowed run had not
--- reached, is adopted, a sibling in an edited file too; so is every first sight in a gate's run (`CI` set at the top
--- level) and in a branch that can't be read, which says so. Only a leaf's
--- own assertion counts as red: a runtime
--- error or a file that fails to load says nothing about what the test asserts. A fresh ledger (a new home, a CI
--- checkout) adopts what it finds and says how many, so a suite that predates the ledger is not reported whole.

local sandbox = prova.fixture("seen-red-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg = root .. "/pkg"
  fs.mkdir(pkg .. "/proofs")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/proofs/steady_test.lua", [[
prova.test("steady", function(t)
  t:expect(1 + 1):equals(2)
end)
]])
  fs.write(pkg .. "/proofs/later_test.lua", 'prova.test("later", function(t) t:expect(2):equals(2) end)\n')
  fs.write(pkg .. "/.gitignore", ".prova/\n")
  -- The committed tree: what is written after this is being written now.
  local git = function(args) shell.run(args, { cwd = pkg, check = true }) end
  git({ "git", "init", "-q" })
  git({ "git", "add", "-A" })
  git({ "git", "-c", "user.email=seen@prova.invalid", "-c", "user.name=seen", "commit", "-qm", "base" })
  -- The switch lives in the tree, so a red and a green are on different trees, never a flake.
  return { root = root, pkg = pkg, mode = pkg .. "/mode" }
end)

--- A test whose body does what `mode` says: pass, fail its own assertion, or raise.
local function add_moody(sb)
  fs.write(sb.mode, "pass")
  fs.write(sb.pkg .. "/proofs/moody_test.lua", string.format([[
local mode = %q
prova.test("moody", function(t)
  local m = fs.read(mode)
  if m == "error" then
    error("boom: not an assertion")
  end
  t:expect(m):equals("pass")
end)
]], sb.mode))
end

local function prova_in(pkg, args)
  local cmd = { prova.bin }
  for _, a in ipairs(args or {}) do
    cmd[#cmd + 1] = a
  end
  return shell.run(cmd, { cwd = pkg, env = { PROVA_VAR_DIR = "" }, merge_stderr = true, timeout = "120s" })
end

local function record(pkg)
  return json.decode(fs.read(pkg .. "/.prova/var/last-run.json"))
end

--- The ledger's seen rows, as { test → greatest state } and in order.
local function seen(pkg)
  local path = pkg .. "/.prova/var/flakes.jsonl"
  local rows, by = {}, {}
  if fs.exists(path) then
    for line in fs.read(path):gmatch("[^\n]+") do
      local row = json.decode(line)
      if row.kind == "seen" then
        rows[#rows + 1] = row
        by[row.test] = row.state
      end
    end
  end
  return by, rows
end

--- The state of the test named `name`, by the end of its key (`<file> › <name>`): a file name never matches.
local function state_of(pkg, name)
  for test, state in pairs((seen(pkg))) do
    local tail = " › " .. name
    if test == name or test:sub(-#tail) == tail then
      return state
    end
  end
  return nil
end

prova.test("a fresh ledger adopts what it finds, and says how many", function(t)
  local sb = t:use(sandbox)
  local r = prova_in(sb.pkg)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "the run says the ledger was fresh"):contains("seen-red: adopted 2 tests on a fresh ledger")
  t:expect(r.stdout, "an adopted test is not reported"):never():contains("never seen red")
  t:expect(record(sb.pkg).seen_adopted):equals(2)
  t:expect(record(sb.pkg).never_seen_red, "nothing unproven"):equals(nil)
  t:expect(state_of(sb.pkg, "steady")):equals("adopted")

  local again = prova_in(sb.pkg)
  t:expect(again.stdout, "adoption is said once"):never():contains("adopted")
  local _, rows = seen(sb.pkg)
  t:expect(#rows, "a run that changes nothing appends nothing"):equals(2)
end)

prova.test("a committed test a narrowed first run never reached is adopted when reached, not failed", function(t)
  local sb = t:use(sandbox)
  local narrow = prova_in(sb.pkg, { "-k", "steady" })
  t:expect(narrow.code, narrow.stdout):equals(0)
  t:expect(narrow.stdout, "the narrowed run adopted what it ran"):contains("adopted 1 test on a fresh ledger")
  local full = prova_in(sb.pkg)
  t:expect(full.code, "a committed test is not being written now\n" .. full.stdout):equals(0)
  t:expect(full.stdout):never():contains("never seen red")
  t:expect(state_of(sb.pkg, "later")):equals("adopted")
end)

prova.test("a test committed on the branch before its first run is still owed its red", function(t)
  local sb = t:use(sandbox)
  local git = function(args) shell.run(args, { cwd = sb.pkg, check = true }) end
  -- The default branch, as a clone knows it: origin/HEAD at the base commit.
  git({ "git", "update-ref", "refs/remotes/origin/main", "HEAD" })
  git({ "git", "symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main" })
  t:expect(prova_in(sb.pkg).code):equals(0)
  fs.write(sb.pkg .. "/proofs/branch_test.lua", 'prova.test("branch", function(t) t:expect(3):equals(3) end)\n')
  git({ "git", "add", "-A" })
  git({ "git", "-c", "user.email=seen@prova.invalid", "-c", "user.name=seen", "commit", "-qm", "a test" })
  local r = prova_in(sb.pkg)
  t:expect(r.code, "committing first is no way round it\n" .. r.stdout):equals(1)
  t:expect(r.stdout):contains("branch_test › branch")
  t:expect(r.stdout, "what the default branch holds is not owed"):never():contains("steady_test › steady")
end)

prova.test("under jj, where every snapshot is a commit, a test the branch adds is owed its red", {
  requires = { "jj", "git" },
}, function(t)
  local root = t:tempdir("jj")
  local remote, pkg = root .. "/remote.git", root .. "/pkg"
  local cfg = root .. "/jj.toml"
  fs.write(cfg, 'user.name = "seen"\nuser.email = "seen@prova.invalid"\n')
  local env = { JJ_CONFIG = cfg }
  local sh = function(args, cwd) return shell.run(args, { cwd = cwd or pkg, env = env, check = true }) end
  sh({ "git", "init", "-q", "--bare", remote }, root)
  sh({ "jj", "git", "init", pkg }, root)
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/.gitignore", ".prova/\n")
  fs.write(pkg .. "/proofs/steady_test.lua", 'prova.test("steady", function(t) t:expect(1):equals(1) end)\n')
  fs.write(pkg .. "/proofs/trunk_test.lua", 'prova.test("trunk", function(t) t:expect(2):equals(2) end)\n')
  sh({ "jj", "commit", "-m", "base" })
  sh({ "jj", "git", "remote", "add", "origin", remote })
  sh({ "jj", "bookmark", "create", "main", "-r", "@-" })
  -- A new bookmark pushes as is from jj 0.39; an older jj asks for --allow-new.
  if shell.run({ "jj", "git", "push", "--bookmark", "main" }, { cwd = pkg, env = env }).code ~= 0 then
    sh({ "jj", "git", "push", "--bookmark", "main", "--allow-new" })
  end
  local run = function(...)
    return shell.run({ prova.bin, ... }, { cwd = pkg, env = { PROVA_VAR_DIR = "", JJ_CONFIG = cfg }, merge_stderr = true })
  end
  t:expect(run("-k", "steady").code, "a fresh ledger adopts what a narrowed run reaches"):equals(0)
  fs.write(pkg .. "/proofs/branch_test.lua", 'prova.test("branch", function(t) t:expect(3):equals(3) end)\n')
  fs.write(pkg .. "/proofs/trunk_test.lua", fs.read(pkg .. "/proofs/trunk_test.lua")
    .. 'prova.test("trunk sibling", function(t) t:expect(4):equals(4) end)\n')
  sh({ "jj", "commit", "-m", "a test" })
  local r = run()
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):contains("branch_test › branch")
  t:expect(r.stdout, "a test the branch adds beside one trunk holds"):contains("trunk_test › trunk sibling")
  t:expect(r.stdout, "the default branch's test, first reached now, is adopted"):never():contains("trunk_test › trunk\n")
end)

prova.test("editing a file names only the tests the branch adds to it, never their unseen siblings", function(t)
  local sb = t:use(sandbox)
  local git = function(args) shell.run(args, { cwd = sb.pkg, check = true }) end
  git({ "git", "update-ref", "refs/remotes/origin/main", "HEAD" })
  git({ "git", "symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main" })
  -- `later` is never reached, so the ledger has no row for it when its file changes.
  t:expect(prova_in(sb.pkg, { "-k", "steady" }).code):equals(0)
  local file = sb.pkg .. "/proofs/later_test.lua"
  fs.write(file, fs.read(file) .. [[
prova.test("later sibling", function(t) t:expect(5):equals(5) end)
for _, n in ipairs({ "one" }) do
  prova.test("built " .. n, function(t) t:expect(n):equals("one") end)
end
]])
  git({ "git", "add", "-A" })
  git({ "git", "-c", "user.email=seen@prova.invalid", "-c", "user.name=seen", "commit", "-qm", "a sibling" })
  local r = prova_in(sb.pkg)
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):contains("1 test never seen red")
  t:expect(r.stdout):contains("later_test › later sibling")
  t:expect(state_of(sb.pkg, "later"), "a sibling the default branch holds"):equals("adopted")
  t:expect(state_of(sb.pkg, "built one"), "a name built at run time is never failed on a guess"):equals("adopted")
end)

prova.test("a branch that can't be read says so and adopts, never fails on it", function(t)
  local root = t:tempdir("unborn")
  local pkg = root .. "/pkg"
  fs.mkdir(pkg .. "/proofs")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/proofs/steady_test.lua", 'prova.test("steady", function(t) t:expect(1):equals(1) end)\n')
  -- No commit yet: HEAD is unborn, so the branch's diff has no base to read.
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  t:expect(prova_in(pkg).code):equals(0)
  fs.write(pkg .. "/proofs/new_test.lua", 'prova.test("new", function(t) t:expect(2):equals(2) end)\n')
  local r = prova_in(pkg)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("seen-red: branch paths unread")
  t:expect(state_of(pkg, "new")):equals("adopted")
end)

prova.test("a gate's run (CI set) adopts a test the branch adds; a prova a proof drives ignores its CI", function(t)
  local sb = t:use(sandbox)
  t:expect(prova_in(sb.pkg).code):equals(0)
  fs.write(sb.pkg .. "/proofs/branch_test.lua", 'prova.test("branch", function(t) t:expect(3):equals(3) end)\n')
  local nested = shell.run({ prova.bin }, {
    cwd = sb.pkg, env = { PROVA_VAR_DIR = "", CI = "true" }, merge_stderr = true, timeout = "120s",
  })
  t:expect(nested.code, "CI read only at the top level\n" .. nested.stdout):equals(1)
  t:expect(nested.stdout):contains("branch_test › branch")
  fs.write(sb.pkg .. "/proofs/gate_test.lua", 'prova.test("gate", function(t) t:expect(4):equals(4) end)\n')
  local gate = shell.run({ prova.bin, "-k", "gate" }, {
    cwd = sb.pkg, env = { PROVA_VAR_DIR = "", CI = "true", PROVA_RUN_DEPTH = "0" }, merge_stderr = true,
    timeout = "120s",
  })
  t:expect(gate.code, gate.stdout):equals(0)
  t:expect(state_of(sb.pkg, "gate")):equals("adopted")
end)

prova.test("a gate's detached worktree of a mirror clone adopts a committed new test", function(t)
  local sb = t:use(sandbox)
  local git = function(args, cwd) shell.run(args, { cwd = cwd or sb.pkg, check = true }) end
  fs.write(sb.pkg .. "/proofs/branch_test.lua", 'prova.test("branch", function(t) t:expect(3):equals(3) end)\n')
  git({ "git", "add", "-A" })
  git({ "git", "-c", "user.email=seen@prova.invalid", "-c", "user.name=seen", "commit", "-qm", "a test" })
  local mirror, wt = sb.root .. "/mirror.git", sb.root .. "/wt"
  git({ "git", "clone", "-q", "--mirror", sb.pkg, mirror }, sb.root)
  git({ "git", "worktree", "add", "-q", "--detach", wt, "HEAD" }, mirror)
  -- A kept ledger that has not seen the new test: the gate's tree from an earlier train.
  t:expect(prova_in(wt, { "-k", "steady" }).code):equals(0)
  local r = prova_in(wt)
  t:expect(r.code, "a gate's tree is never where a test is written\n" .. r.stdout):equals(0)
  t:expect(state_of(wt, "branch")):equals("adopted")
end)

prova.test("a test added later is named until its own assertion goes red; a runtime error does not count", function(t)
  local sb = t:use(sandbox)
  prova_in(sb.pkg)
  add_moody(sb)

  local new = prova_in(sb.pkg)
  t:expect(new.code, "the tests passed, and it fails the run\n" .. new.stdout):equals(1)
  t:expect(new.stdout, "every test passed"):contains("3 passed, 0 failed")
  t:expect(new.stdout):contains("1 test never seen red, so never shown to catch a broken system: this fails the run")
  t:expect(new.stdout, "asking for a falsifier"):contains("`falsified_by`")
  t:expect(new.stdout, "naming it"):contains("moody")
  t:expect(new.stdout, "not the adopted one"):never():contains("  proofs/steady")
  local never = record(sb.pkg).never_seen_red
  t:expect(#never):equals(1)
  t:expect(never[1]):contains("moody")
  t:expect(state_of(sb.pkg, "moody")):equals("new")
  local warned = prova_in(sb.pkg, { "--never-seen-red=warn" })
  t:expect(warned.code, "warn names it without failing\n" .. warned.stdout):equals(0)
  t:expect(warned.stdout):contains("seen-red: 1 test never seen red")

  fs.write(sb.mode, "error")
  local raised = prova_in(sb.pkg)
  t:expect(raised.code, raised.stdout):equals(1)
  t:expect(raised.stdout, "a run red for its own reasons names it as a note"):contains("seen-red: 1 test never seen red")
  t:expect(raised.stdout, "never as what failed it"):never():contains("this fails the run")
  t:expect(state_of(sb.pkg, "moody"), "a raise is not its assertion"):equals("new")
  fs.write(sb.mode, "pass")
  local still = prova_in(sb.pkg)
  t:expect(still.code, "so it still fails the run\n" .. still.stdout):equals(1)
  t:expect(still.stdout):contains("1 test never seen red")

  fs.write(sb.mode, "fail")
  local red = prova_in(sb.pkg)
  t:expect(red.code, red.stdout):equals(1)
  t:expect(state_of(sb.pkg, "moody"), "its own assertion failed"):equals("red")
  fs.write(sb.mode, "pass")
  local green = prova_in(sb.pkg)
  t:expect(green.code, green.stdout):equals(0)
  t:expect(green.stdout, "seen red once, never named again"):never():contains("never seen red")
  t:expect(record(sb.pkg).never_seen_red):equals(nil)
end)

prova.test("a file that fails to load writes no seen row; once it loads, its test is new, not red", function(t)
  local sb = t:use(sandbox)
  prova_in(sb.pkg)
  local broken = sb.pkg .. "/proofs/broken_test.lua"
  fs.write(broken, 'prova.test("broken", function(t)\n  t:expect(1):equals(\nend)\n')
  local _, before = seen(sb.pkg)
  local r = prova_in(sb.pkg)
  t:expect(r.code, r.stdout):equals(1)
  local _, after = seen(sb.pkg)
  t:expect(#after, "a load error is no leaf's assertion: no row for any node of it"):equals(#before)

  fs.write(broken, 'prova.test("broken", function(t)\n  t:expect(1):equals(1)\nend)\n')
  local fixed = prova_in(sb.pkg)
  t:expect(fixed.code, "loaded and passing, never red\n" .. fixed.stdout):equals(1)
  t:expect(state_of(sb.pkg, "broken")):equals("new")
  t:expect(fixed.stdout):contains("1 test never seen red")
end)

prova.test("a falsify run turns a test red and counts it seen red; it is never failed by what it judged", function(t)
  local sb = t:use(sandbox)
  prova_in(sb.pkg)
  -- `setup` runs under falsify only as `guarded`'s dependency: it passes there, never seen red.
  fs.write(sb.pkg .. "/proofs/guarded_test.lua", [[
local state = { broken = false }
local setup = prova.test("setup", function(t) t:expect(state.broken):equals(false) end)
prova.test("guarded", { depends_on = { setup }, falsified_by = function(t) state.broken = true end }, function(t)
  t:expect(state.broken):equals(false)
end)
]])
  t:expect(prova_in(sb.pkg).stdout):contains("2 tests never seen red")
  local f = prova_in(sb.pkg, { "tests", "falsify" })
  t:expect(f.code, "the falsifier turned it red, so falsify passes, its passing dependency notwithstanding\n" .. f.stdout):equals(0)
  t:expect(f.stdout, "a falsify run names none"):never():contains("never seen red")
  -- Red under its falsifier answers what a first green would ask, so it is kept as green and never asked.
  t:expect(state_of(sb.pkg, "guarded")):equals("green")
  t:expect(state_of(sb.pkg, "setup"), "a dependency that only passed is not seen red"):equals("new")
  local after = prova_in(sb.pkg)
  t:expect(after.stdout, "only the dependency is left"):contains("1 test never seen red")
  t:expect(after.stdout, "and the guarded test is not"):never():contains("guarded_test › guarded")
  t:expect(after.stdout, "nor asked what a falsifier already answered"):never():contains("first-green")
end)

--- One MCP `run` call over stdio, answered by id: the decoded result and its error flag.
local function mcp_run(t, pkg, arguments)
  local sess = stdio.spawn(t, {
    cmd = { prova.bin, "mcp" },
    cwd = pkg,
    env = { PROVA_VAR_DIR = "" },
    framing = "line",
    codec = "json",
  })
  sess:send({
    jsonrpc = "2.0",
    id = 1,
    method = "initialize",
    params = { protocolVersion = "2024-11-05", capabilities = {}, clientInfo = { name = "proof", version = "0" } },
  })
  sess:recv({ where = { id = 1 }, timeout = "60s" })
  sess:send({ jsonrpc = "2.0", method = "notifications/initialized" })
  sess:send({ jsonrpc = "2.0", id = 2, method = "tools/call", params = { name = "run", arguments = arguments or {} } })
  local resp = sess:recv({ where = { id = 2 }, timeout = "120s" })
  sess:eof()
  sess:wait({ timeout = "60s" })
  return json.decode(resp.result.content[1].text), resp.result.isError
end

prova.test("the MCP run answer names them too, an error unless asked to warn", function(t)
  local sb = t:use(sandbox)
  local first, first_error = mcp_run(t, sb.pkg)
  t:expect(first.seen_adopted, "a fresh ledger, over MCP as on the CLI"):equals(2)
  t:expect(first_error):equals(false)
  add_moody(sb)
  local answer, is_error = mcp_run(t, sb.pkg)
  t:expect(is_error, "as the CLI fails the run"):equals(true)
  t:expect(answer.failed, "no test failed"):equals(0)
  t:expect(#answer.never_seen_red):equals(1)
  t:expect(answer.never_seen_red[1]):contains("moody")
  t:expect(answer.never_seen_red_fails):contains("falsified_by")
  t:expect(state_of(sb.pkg, "moody"), "kept in the same ledger the CLI keeps"):equals("new")
  local warned, warned_error = mcp_run(t, sb.pkg, { never_seen_red = "warn" })
  t:expect(warned_error, "warn names without failing"):equals(false)
  t:expect(#warned.never_seen_red):equals(1)
end)

--- First green (docs/design/agent-ergonomics.md#first-green): a test seen red that passes for the first time since asks,
--- once, what broken system would still pass it. A note, never a failure; said on the CLI and in the MCP answer, and
--- never again for that test, whatever it does after.
prova.test("a test's first green since its red asks once what broken system would still pass it", {
  covers = "docs/design/agent-ergonomics.md#first-green",
}, function(t)
  local sb = t:use(sandbox)
  prova_in(sb.pkg)
  add_moody(sb)
  prova_in(sb.pkg, { "--never-seen-red=warn" })
  fs.write(sb.mode, "fail")
  prova_in(sb.pkg)
  t:expect(state_of(sb.pkg, "moody")):equals("red")

  fs.write(sb.mode, "pass")
  local first = prova_in(sb.pkg)
  t:expect(first.code, "a note, never a failure\n" .. first.stdout):equals(0)
  t:expect(first.stdout, "asked on its first green"):contains("what broken system would still pass")
  t:expect(first.stdout, "naming it"):contains("moody_test › moody")
  t:expect(first.stdout, "pointing to a falsifier"):contains("falsified_by")
  t:expect(record(sb.pkg).first_green[1]):contains("moody")
  t:expect(state_of(sb.pkg, "moody"), "kept, so it is asked once"):equals("green")

  local later = prova_in(sb.pkg)
  t:expect(later.stdout, "never on a later green"):never():contains("what broken system")
  t:expect(record(sb.pkg).first_green, "nor in its record"):equals(nil)
  fs.write(sb.mode, "fail")
  prova_in(sb.pkg)
  t:expect(state_of(sb.pkg, "moody"), "red again does not undo it"):equals("green")
  fs.write(sb.mode, "pass")
  t:expect(prova_in(sb.pkg).stdout, "so it is never asked twice"):never():contains("what broken system")
end)

prova.test("the MCP run answer asks it too, on the first green only", {
  covers = "docs/design/agent-ergonomics.md#first-green",
}, function(t)
  local sb = t:use(sandbox)
  mcp_run(t, sb.pkg)
  add_moody(sb)
  mcp_run(t, sb.pkg, { never_seen_red = "warn" })
  fs.write(sb.mode, "fail")
  mcp_run(t, sb.pkg)
  fs.write(sb.mode, "pass")
  local first, first_error = mcp_run(t, sb.pkg)
  t:expect(first_error, "a note, never an error"):equals(false)
  t:expect(#first.first_green):equals(1)
  t:expect(first.first_green[1]):contains("moody")
  t:expect(first.first_green_asks):contains("what broken system would still pass")
  local later = mcp_run(t, sb.pkg)
  t:expect(later.first_green, "never on a later green"):equals(nil)
  t:expect(later.first_green_asks):equals(nil)
end)
