--- `http` names its client: a request with no `User-Agent` sends `prova/<version>`, and an author's own
--- header is sent as given. GitHub's API answers 403 to a request with none, so a reminder watching an
--- upstream release or issue tripped on it before it could look. Driven through `prova.bin`, so the
--- header proven is the subject's.

local function run(ctx, body)
  local proj = ctx:tempdir() .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/ua_test.lua", body)
  return shell.run(prova.bin, { cwd = proj, merge_stderr = true, timeout = "60s" })
end

local ECHO = [[
local function echo(t)
  local m = http.mock(t)
  m:on{ method = "GET", path = "/ua" }:reply(function(req)
    local ua
    for k, v in pairs(req.headers) do
      if k:lower() == "user-agent" then ua = v end
    end
    return { status = 200, json = { ua = ua or "" } }
  end)
  return m
end
]]

prova.test("a request with no User-Agent names prova and its version", function(t)
  local r = run(t, ECHO .. [[
prova.test("ua", function(t)
  local m = echo(t)
  t:expect(http.get(m.url .. "/ua"):json().ua):matches("^prova/%d+%.%d+%.%d+")
end)
]])
  t:expect(r.code, r.stdout):equals(0)
end)

prova.test("an author's own User-Agent is sent as given", function(t)
  local r = run(t, ECHO .. [[
prova.test("ua", function(t)
  local m = echo(t)
  local got = http.get(m.url .. "/ua", { headers = { ["User-Agent"] = "my-watcher" } }):json().ua
  t:expect(got):equals("my-watcher")
end)
]])
  t:expect(r.code, r.stdout):equals(0)
end)
