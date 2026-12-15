--- Black-box surface of the inhabited verbs — the registration door, the running record, and
--- the detached supervisor that reuses the one in-process teardown path.
---
--- The contract (docs/design/topologies.md): `[topologies]` is the whole surface for
--- `up`/`start`/`watch`/`ps` and no proof files are loaded; a topology declared only in a test
--- file is refused with the entry to add; a running `up` self-registers a record (pid +
--- endpoints) under `<home>/.prova/var/running/` and removes it on clean teardown; `start` is a
--- supervisor over attached `up`, so `down` runs the SAME `ctx:manage`/`ctx:defer` teardown in
--- the detached child.
---
--- Everything here is deliberately resourceless — a factory returning plain `{ url = ... }`
--- shapes — so the verb machinery is pinned without Docker in the loop.

local scratch = prova.fixture("topology-verbs-scratch", Scope.File, function(ctx)
  -- Each call names its own directory, so asking twice for "1" is the same place and
  -- the scratch tree on disk says which sandbox is which.
  local nth = 0
  return function()
    nth = nth + 1
    return ctx:tempdir(tostring(nth))
  end
end)

local function run(dir, args, env)
  return shell.run(prova.bin .. " " .. args, { cwd = dir, env = env or {}, merge_stderr = true })
end

--- A package with one registered, resourceless topology and one green proof. The factory defers
--- a marker write (path via PROVA_PROOF_MARKER) so its teardown is observable from outside the
--- process that runs it.
local function registered(root)
  fs.mkdir(root .. "/proofs")
  fs.mkdir(root .. "/plugins")
  fs.write(root .. "/prova.toml", [[
[run]
proofs = ["proofs"]

[dependencies]
kitchen = "plugins/kitchen.lua"

[topologies]
orders = { package = "kitchen", factory = "orders" }
]])
  fs.write(root .. "/plugins/kitchen.lua", [[
local M = {}
function M.orders(ctx)
  local marker = os.getenv("PROVA_PROOF_MARKER")
  if marker then ctx:defer(function() fs.write(marker, "torn-down") end) end
  return { svc = { url = "http://127.0.0.1:19999" } }
end
return M
]])
  fs.write(root .. "/proofs/a_test.lua",
    'prova.test("the suite runs", function(t) t:expect(1):equals(1) end)\n')
end

-- ── the registration door ────────────────────────────────────────────────────────────────────

prova.test("the inhabited verbs read [topologies] and load no proof files",
  { covers = "docs/design/topologies.md#registration-is-the-only-door" }, function(t)
  local root = t:use(scratch)()
  registered(root)
  -- A proof file that raises at load. If an inhabited verb loaded proof files, this would kill
  -- it — the run path proves the mine is armed, the verb path proves it was never stepped on.
  fs.write(root .. "/proofs/broken_test.lua",
    'error("this file must never load under an inhabited verb")\n')

  local r = run(root, "start orders")
  t:defer(function() run(root, "down orders") end)
  t:expect(r.code, "stands up despite the broken proof file"):equals(0)
  t:expect(r.stdout, "endpoints printed"):contains("http://127.0.0.1:19999")
  t:expect(r.stdout):never():contains("must never load")

  local test_path = run(root, "")
  t:expect(test_path.code, "the run path DOES load it — the mine is real"):never():equals(0)
end)

prova.test("a topology declared only in a test file is refused, and the refusal teaches the fix",
  { covers = "docs/design/topologies.md#test-only-topology-is-not-addressable" }, function(t)
  local root = t:use(scratch)()
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/topo_test.lua", [[
local env = prova.topology("hidden", function(ctx) return { svc = { url = "http://x" } } end)
prova.test("uses it", function(t) t:use(env) t:expect(1):equals(1) end)
]])

  local r = run(root, "up hidden")
  t:expect(r.code):equals(78)
  t:expect(r.stdout, "names the missing topology"):contains('no topology "hidden"')
  t:expect(r.stdout, "prints the entry to add"):contains("[topologies]")
  t:expect(r.stdout):never():contains("no topologies defined")

  -- The same declaration is untouched as a fixture: the test door still works.
  local test_path = run(root, "")
  t:expect(test_path.code, "the test path still consumes it"):equals(0)
end)

-- ── the running record ───────────────────────────────────────────────────────────────────────

prova.test("a running topology self-registers pid and endpoints, and clean teardown removes the record",
  { covers = "docs/design/topologies.md#up-self-registers" }, function(t)
  local root = t:use(scratch)()
  registered(root)

  run(root, "start orders")
  t:defer(function() run(root, "down orders") end)

  local record_path = root .. "/.prova/var/running/orders.json"
  t:expect(record_path):exists()
  local record = json.decode(fs.read(record_path))
  t:expect(record.pid, "the pid to signal"):is_truthy()
  t:expect(record.endpoints[1].url, "the endpoints as connect strings")
    :equals("http://127.0.0.1:19999")

  run(root, "down orders")
  t:expect(fs.exists(record_path), "clean teardown removes the record"):equals(false)
end)

prova.test("the running record's value is plain data: functions, userdata and method-only tables are left out",
  { covers = "docs/design/topologies.md#projection-is-plain-data" }, function(t)
  local root = t:use(scratch)()
  registered(root)
  fs.write(root .. "/plugins/kitchen.lua", [[
local M = {}
function M.orders(ctx)
  return {
    svc = { url = "http://127.0.0.1:19999" },
    kubeconfig = "/tmp/kind-a.kubeconfig",
    kubectl = function() end,
    cluster = { name = "kind-a", exec = function() end, logs = function() end },
    methods = { a = function() end },
    argv = { "get", function() end, "pods" },
    ctx = ctx,
  }
end
return M
]])
  run(root, "start orders")
  t:defer(function() run(root, "down orders") end)
  local record_path = root .. "/.prova/var/running/orders.json"
  t:expect(record_path):exists()
  local text = fs.read(record_path)
  t:expect(text, "no function or userdata written as its tostring"):never():contains("function: ")
  t:expect(text, "no userdata either"):never():contains("Ctx")
  local value = json.decode(text).value
  t:expect(value.kubeconfig, "plain data kept"):equals("/tmp/kind-a.kubeconfig")
  t:expect(value.cluster.name, "a handle's data kept"):equals("kind-a")
  t:expect(value.cluster.exec, "its method left out"):equals(nil)
  t:expect(value.kubectl, "a function left out"):equals(nil)
  t:expect(value.methods, "a table of methods only, left out"):equals(nil)
  t:expect(value.ctx, "userdata left out"):equals(nil)
  t:expect(value.argv[3], "an array keeps its places"):equals("pods")
  t:expect(value.svc.url):equals("http://127.0.0.1:19999")
end)

prova.test("ps says each topology's plain fields under its endpoints, and --json gives the whole value",
  { covers = "docs/design/topologies.md#ps-shows-the-value" }, function(t)
  local root = t:use(scratch)()
  registered(root)
  fs.write(root .. "/plugins/kitchen.lua", [[
local M = {}
function M.orders(ctx)
  return {
    svc = { url = "http://127.0.0.1:19999" },
    kubeconfig = "/tmp/kind-a.kubeconfig",
    cluster = { name = "kind-a", exec = function() end },
    token = os.getenv("DEMO_API_TOKEN"),
    note = "bearer " .. os.getenv("DEMO_API_TOKEN"),
    api_key = os.getenv("DEMO_PLAIN"),
    motd = "line one\nline two",
    db = { url = "postgres://app:pw-gen-881@127.0.0.1:5432/app" },
    cache_conn = "redis://:pw-gen-552@127.0.0.1:6379",
    b64_conn = "postgres://app:pw-gen-a/b+c@127.0.0.1:5433/app",
    at_conn = "redis://:pw-gen-p@ss@127.0.0.1:6380",
    query_conn = "postgres://127.0.0.1:5434/app?user=app&password=pw-gen-query",
    libpq = "host=127.0.0.1 user=app password=pw-gen-libpq dbname=app",
    net_conn = "Server=127.0.0.1;User Id=app;Password=pw-gen-net;",
    go_conn = "app:pw-gen-go@tcp(127.0.0.1:3306)/app",
    odbc = "Server=127.0.0.1;Uid=sa;Pwd=pw-gen-odbc x&y;",
    blob = "AccountKey=pw-gen-az==;",
    digits_conn = "postgres://app:123/pw-gen-dig@127.0.0.1:5435/app",
    hook_url = "https://pw-gen-tok-0123456789@127.0.0.1/x",
    odbc_braced = "Server=127.0.0.1;PWD={pw-gen-br;ace}}x};Database=app",
    mark_conn = "postgres://app:pw-gen-q?u#x@127.0.0.1:5436/app",
    -- Sorts last, past ps's 20 lines, so ps cuts it and only --json says it.
    xe_conn = 'jdbc:oracle:thin:app/"pw-gen-or@cl e"@127.0.0.1:1521/svc',
    tenants = { [os.getenv("DEMO_API_TOKEN")] = "svc-a" },
  }
end
return M
]])
  -- A secret longer than ps's cut, so a mask applied after the cut would leave its head in clear.
  local token = "s3cr3t-ps-proof-" .. string.rep("v", 300)
  local head = token:sub(1, 40)
  local env = { DEMO_API_TOKEN = token, DEMO_PLAIN = "plain-by-key-77q" }
  run(root, "start orders", env)
  t:defer(function() run(root, "down orders") end)
  -- ps from another shell: none of the holder's variables.
  local ps = run(root, "ps")
  t:expect(ps.stdout, "the holder's secret masked in any shell"):never():contains(head)
  t:expect(ps.stdout, "a secret-named key masked whatever its value"):never():contains("plain-by-key-77q")
  t:expect(ps.stdout, "the field still said"):contains("    token = [redacted:")
  t:expect(ps.stdout, "a secret inside a string masked whole"):contains("    note = bearer [redacted:DEMO_API_TOKEN]")
  t:expect(ps.stdout, "a line break said, one line a field"):contains("    motd = line one\\nline two")
  t:expect(ps.stdout, "a generated password in a url masked"):never():contains("pw-gen-")
  t:expect(ps.stdout, "an endpoint's url still says where"):contains("    db  postgres://app:[redacted:password]@127.0.0.1:5432/app")
  t:expect(ps.stdout, "a field's url still says where"):contains("    cache_conn = redis://:[redacted:password]@127.0.0.1:6379")
  t:expect(ps.stdout, "a password holding a raw / masked whole")
    :contains("    b64_conn = postgres://app:[redacted:password]@127.0.0.1:5433/app")
  t:expect(ps.stdout, "a password holding a raw @ masked whole")
    :contains("    at_conn = redis://:[redacted:password]@127.0.0.1:6380")
  t:expect(ps.stdout, "a query's password masked")
    :contains("    query_conn = postgres://127.0.0.1:5434/app?user=app&password=[redacted:password]")
  t:expect(ps.stdout, "libpq's password masked")
    :contains("    libpq = host=127.0.0.1 user=app password=[redacted:password] dbname=app")
  t:expect(ps.stdout, "a .NET password masked")
    :contains("    net_conn = Server=127.0.0.1;User Id=app;Password=[redacted:password];")
  t:expect(ps.stdout, "ODBC's Pwd masked to its ;")
    :contains("    odbc = Server=127.0.0.1;Uid=sa;Pwd=[redacted:password];")
  t:expect(ps.stdout, "a name ending in Key masked")
    :contains("    blob = AccountKey=[redacted:password];")
  t:expect(ps.stdout, "a password starting with digits and / is no port outside http")
    :contains("    digits_conn = postgres://app:[redacted:password]@127.0.0.1:5435/app")
  t:expect(ps.stdout, "Go's tcp( form masked")
    :contains("    go_conn = app:[redacted:password]@tcp(127.0.0.1:3306)/app")
  t:expect(ps.stdout, "a token used as the user masked")
    :contains("    hook_url = https://[redacted:userinfo]@127.0.0.1/x")
  t:expect(ps.stdout, "ODBC's braced PWD masked past its } and ;")
    :contains("    odbc_braced = Server=127.0.0.1;PWD=[redacted:password];Database=app")
  t:expect(ps.stdout, "a password holding ? and # masked outside http")
    :contains("    mark_conn = postgres://app:[redacted:password]@127.0.0.1:5436/app")
  t:expect(ps.stdout, "a field past 20 lines is cut, and --json named"):contains("    … 1 more (prova ps --json)")
  t:expect(ps.stdout, "a secret used as a key masked"):contains("    tenants.[redacted:DEMO_API_TOKEN] = svc-a")
  t:expect(ps.stdout, "where the kubeconfig is"):contains("    kubeconfig = /tmp/kind-a.kubeconfig")
  t:expect(ps.stdout, "a nested field by its path"):contains("    cluster.name = kind-a")
  t:expect(ps.stdout, "the endpoint's url said once"):never():contains("svc.url")
  local listed = run(root, "ps --json")
  t:expect(listed.code, listed.stdout):equals(0)
  t:expect(listed.stdout, "--json masked in any shell too"):never():contains(head)
  t:expect(listed.stdout, "--json masks a secret-named key"):never():contains("plain-by-key-77q")
  t:expect(listed.stdout, "--json masks a url's password"):never():contains("pw-gen-")
  local all = json.decode(listed.stdout)
  t:expect(all[1].value.token, "the field kept, masked"):equals("[redacted:token]")
  t:expect(all[1].name):equals("orders")
  t:expect(all[1].value.kubeconfig):equals("/tmp/kind-a.kubeconfig")
  t:expect(all[1].endpoints[1].url, "an endpoint's password masked"):equals("postgres://app:[redacted:password]@127.0.0.1:5432/app")
  t:expect(all[1].value.xe_conn, "Oracle's user/password@ masked, a quoted one past its quote")
    :equals("jdbc:oracle:thin:app/[redacted:password]@127.0.0.1:1521/svc")
  t:expect(all[1].endpoints[2].url):equals("http://127.0.0.1:19999")
end)

-- ── the detached supervisor ──────────────────────────────────────────────────────────────────

prova.test("start leaves it running, ps sees it, and down runs the same teardown in the child",
  { covers = "docs/design/topologies.md#detached-supervises-attached" }, function(t)
  local root = t:use(scratch)()
  registered(root)
  local marker = root .. "/marker.txt"

  local started = run(root, "start orders", { PROVA_PROOF_MARKER = marker })
  t:defer(function() run(root, "down orders") end)
  t:expect(started.code):equals(0)
  t:expect(fs.exists(marker), "still running — teardown has not fired"):equals(false)

  local ps = run(root, "ps")
  t:expect(ps.stdout):contains("orders")
  t:expect(ps.stdout, "ps reports the endpoints too"):contains("http://127.0.0.1:19999")

  local down = run(root, "down orders")
  t:expect(down.code):equals(0)
  -- The teardown runs in the detached CHILD on SIGTERM, so give it a beat to land.
  for _ = 1, 20 do
    if fs.exists(marker) then break end
    shell.run("sleep 0.1")
  end
  t:expect(marker):exists()
  t:expect(fs.read(marker), "the factory's own deferred teardown ran"):equals("torn-down")
end)
