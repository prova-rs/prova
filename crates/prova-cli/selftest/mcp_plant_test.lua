--- A plant over MCP is a NAMED JOB: `run { falsify, patch }` starts it detached and answers at once, and
--- `job { name }` says what became of it, within a bound. Black-box over stdio, each request written once
--- the last reply is back (see mcp_test.lua); hermetic (git, no network). Every plant is in a scratch
--- repository of its own.

local prova_bin = assert(prova.bin, "prova.bin not injected by the runtime")

local PATCH = "--- a/value.txt\n+++ b/value.txt\n@@ -1 +1 @@\n-good\n+bad\n"

--- A clean scratch repository holding one package, and the patch beside it. Its row `waits` is up
--- (`<base>/up`) and holds, bounded, for `<base>/go` (or for its scratch to go away); `the value is good` reads what the patch changes.
local scratch = prova.fixture("mcp-plant-repo", Scope.Test, function(ctx)
  local base = ctx:tempdir("plant")
  local repo = base .. "/repo"
  fs.mkdir(repo .. "/tests")
  fs.write(base .. "/plant.diff", PATCH)
  fs.write(repo .. "/prova.toml", '[run]\nproofs = ["tests"]\n')
  fs.write(repo .. "/.gitignore", "/.luarc.json\n")
  fs.write(repo .. "/value.txt", "good\n")
  fs.write(repo .. "/tests/value_test.lua", [[
prova.test("the value is good", function(t)
  t:expect(fs.read(prova.root .. "/value.txt")):equals("good\n")
end)
prova.test("waits", function(t)
  local base = prova.root .. "/.."
  shell.run({ "sh", "-c", "touch up; until [ -e go ] || [ ! -e up ]; do sleep 0.05; done" }, { cwd = base, timeout = "120s" })
  t:expect(fs.read(prova.root .. "/value.txt")):equals("good\n")
end)
]])
  local made = shell.run("git init -q && git add -A && "
    .. "git -c user.name=t -c user.email=t@t commit -q -m clean", { cwd = repo, merge_stderr = true })
  assert(made.code == 0, made.stdout)
  ctx:defer(function() fs.write(base .. "/go", "") end)
  return { base = base, dir = repo, patch = base .. "/plant.diff" }
end)

--- `prova mcp` in `dir`, shaken hands with. Its `tool(name, arguments)` answers the decoded text (the text
--- itself when it is no JSON), the error flag, and the text.
local function server(t, dir)
  local sess = stdio.spawn(t, { cmd = { prova_bin, "mcp" }, cwd = dir, framing = "line", codec = "json" })
  sess:send({ jsonrpc = "2.0", id = 1, method = "initialize", params = {
    protocolVersion = "2024-11-05",
    capabilities = {},
    clientInfo = { name = "prova-selftest", version = "0" },
  } })
  sess:recv({ where = { id = 1 }, timeout = "60s" })
  sess:send({ jsonrpc = "2.0", method = "notifications/initialized" })
  local id = 1
  return function(name, arguments)
    id = id + 1
    sess:send({ jsonrpc = "2.0", id = id, method = "tools/call", params = { name = name, arguments = arguments } })
    local reply = sess:recv({ where = { id = id }, timeout = "30s" })
    assert(reply.result, json.encode(reply.error or {}))
    local text = reply.result.content[1].text
    local ok, value = pcall(json.decode, text)
    return ok and value or text, reply.result.isError == true, text
  end
end

--- Ask after `name` until it has ended: each ask is bounded by the tool itself, and so are the asks.
local function ended(tool, name)
  for _ = 1, 6 do
    local answer, err = tool("job", { name = name, wait_s = 20 })
    if answer.state ~= "running" then return answer, err end
  end
  error("the job never ended: " .. name)
end

--- A plant over the row that waits, started, its row up.
local function waiting_plant(tool, repo)
  local began = tool("run", { falsify = true, patch = repo.patch, keywords = { "waits" } })
  assert(began.job, json.encode(began))
  local up = shell.run({ "sh", "-c", "n=0; until [ -e up ]; do n=$((n+1)); [ $n -gt 1200 ] && exit 1; sleep 0.05; done" },
    { cwd = repo.base, timeout = "90s" })
  assert(up.code == 0, "the row never came up")
  return began
end

prova.group("prova mcp: a plant is a named job", { requires = { "git", "unix" } }, function(g)
  g:test("run with a patch answers at once, and job says done with the plant's last line", function(t)
    local repo = t:use(scratch)
    local tool = server(t, repo.dir)
    -- The row holds for `go`, which only this test writes, so the answer came while the child ran.
    local began = waiting_plant(tool, repo)
    t:expect(began.state):equals("running")
    t:expect(began.job):matches("^plant%-%d+%-%d+$")
    t:expect(began.said):contains(began.job)
    t:expect(fs.exists(began.log), "its log is where it says"):is_true()
    t:expect(tool("job", { name = began.job, wait_s = 0 }).state, "its child still runs"):equals("running")
    local ps = shell.run({ prova_bin, "ps" }, { cwd = repo.dir, merge_stderr = true })
    t:expect(ps.stdout):contains("no topologies running")
    t:expect(ps.stdout, "a job is no topology"):never():contains(began.job)

    fs.write(repo.base .. "/go", "")
    local done, err = ended(tool, began.job)
    t:expect(done.state):equals("done")
    t:expect(err, "a pass is no error"):equals(false)
    t:expect(done.exit):equals(0)
    t:expect(done.pass):is_true()
    t:expect(done.last_line):contains(": red on 1 of 1 run (run-")
    t:expect(done.last_line):contains("; tree restored")
    t:expect(#done.runs):equals(1)
    t:expect(done.runs[1].verdict):equals("red")
    t:expect(done.last_line):contains(done.runs[1].run_id)
    t:expect(fs.read(repo.dir .. "/value.txt")):equals("good\n")
    -- Asked again, and by another server: the record is on disk.
    t:expect(tool("job", { name = began.job }).last_line):equals(done.last_line)
    t:expect(server(t, repo.dir)("job", { name = began.job }).last_line):equals(done.last_line)
  end)

  g:test("a plant over another package is asked after there, with its selection, runs and refusals", function(t)
    local repo = t:use(scratch)
    local tool = server(t, repo.base)
    local began = tool("run", {
      package = repo.dir, falsify = true, patch = "../plant.diff", runs = 2, nodes = { "the value is good" },
    })
    t:expect(began.said):contains("package = ")
    local done
    for _ = 1, 6 do
      done = tool("job", { name = began.job, package = repo.dir, wait_s = 20 })
      if done.state ~= "running" then break end
    end
    t:expect(done.last_line):contains(": red on 2 of 2 runs (run-")
    t:expect(#done.runs):equals(2)

    -- A dirty tree is the plant's own refusal: an outcome, not a pass, with what it said.
    fs.write(repo.dir .. "/value.txt", "changed\n")
    began = tool("run", { package = repo.dir, falsify = true, patch = repo.patch })
    local refused, err
    for _ = 1, 6 do
      refused, err = tool("job", { name = began.job, package = repo.dir, wait_s = 20 })
      if refused.state ~= "running" then break end
    end
    t:expect(refused.state):equals("done")
    t:expect(err):is_true()
    t:expect(refused.pass):equals(false)
    t:expect(refused.exit):equals(78)
    t:expect(refused.last_line):contains("the working tree is not clean")
  end)

  g:test("a job whose child is killed died: never running", function(t)
    local repo = t:use(scratch)
    local tool = server(t, repo.dir)
    local began = waiting_plant(tool, repo)
    local record = json.decode(fs.read((began.log:gsub("%.log$", ".json"))))
    t:expect(record.schema):equals(1)
    t:expect(record.state):equals("running")
    t:expect(record.argv[1]):equals("tests")
    t:expect(shell.run({ "kill", "-9", tostring(math.tointeger(record.pid)) }).code):equals(0)
    local died, err = ended(tool, began.job)
    t:expect(died.state):equals("died")
    t:expect(err):is_true()
    t:expect(died.said):contains("died without an outcome; its log is " .. began.log)
    t:expect(tool("job", { name = began.job, wait_s = 0 }).state, "as often as it is asked"):equals("died")
  end)

  g:test("an unknown job is refused, listing the jobs there are", function(t)
    local repo = t:use(scratch)
    local tool = server(t, repo.dir)
    local _, none_err, none = tool("job", { name = "plant-1-1", wait_s = 0 })
    t:expect(none_err):is_true()
    t:expect(none):contains("the jobs there: none")
    local began = tool("run", { falsify = true, patch = repo.patch, keywords = { "value is good" } })
    ended(tool, began.job)
    for _, name in ipairs({ "plant-1-1", "orders", "../running/" .. began.job }) do
      local _, err, text = tool("job", { name = name, wait_s = 0 })
      t:expect(err):is_true()
      t:expect(text):contains("no job")
      t:expect(text):contains("the jobs there: " .. began.job)
    end
  end)

  g:test("the plant's fields belong to falsify: a usage error by name, and nothing starts", function(t)
    local repo = t:use(scratch)
    local tool = server(t, repo.dir)
    for _, case in ipairs({
      { { patch = repo.patch, keywords = { "value is good" } }, "patch plants a defect for run { falsify = true" },
      { { falsify = true, runs = 2 }, "runs and cases judge a plant" },
      { { cases = { "x" } }, "runs and cases judge a plant" },
      { { falsify = true, patch = repo.patch, runs = 0 }, "runs expects a positive integer" },
      { { falsify = true, patch = repo.patch, runs = 33 }, "at most 32" },
      { { falsify = true, patch = repo.patch, topology = "orders" }, "patch takes no topology" },
      { { falsify = true, patch = repo.base .. "/absent.diff" }, "cannot read" },
    }) do
      local _, err, text = tool("run", case[1])
      t:expect(err, json.encode(case[1])):is_true()
      t:expect(text):contains(case[2])
    end
    t:expect(#fs.glob(repo.dir, ".prova/var/running/*.json"), "no job was started"):equals(0)
  end)
end)
