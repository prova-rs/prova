--- Package spec sources (docs/plans/package-spec-sources.md): a standards package states its rules as
--- claims in its own docs and declares the proofs for them inside every consumer. A consumer that
--- declares `[[specs.source]] type = "package"` answers for those claims, addressed
--- `<package>:<path>#<id>`, and the package's own proofs keep plain `covers`, qualified by the package
--- that declared them. Each proof builds a consumer with a path dependency and runs a child prova.

local function consumer(t, opts)
  opts = opts or {}
  local root = t:tempdir()
  local proj = root .. "/consumer"
  fs.mkdir(proj .. "/proofs")
  fs.mkdir(proj .. "/docs")
  local alias = opts.alias or "std"
  for _, pkg in ipairs(opts.packages or { alias }) do
    local dir = proj .. "/" .. pkg .. "-pkg"
    fs.mkdir(dir .. "/docs")
    fs.write(dir .. "/docs/standards.md", "<!-- claim: go-vet -->\ngo vet passes.\n\n<!-- claim: tidy -->\ngo mod tidy is clean.\n")
    fs.write(dir .. "/init.lua", string.format([[
return {
  check = function()
    prova.test(%q, { covers = "docs/standards.md#go-vet" }, function(t) t:expect(1):equals(1) end)
  end,
  helper = function(name, covers)
    prova.test(name, { covers = covers }, function(t) t:expect(1):equals(1) end)
  end,
}
]], pkg .. ": go vet passes"))
  end
  local deps, sources = {}, {}
  for _, pkg in ipairs(opts.packages or { alias }) do
    deps[#deps + 1] = string.format('%s = "./%s-pkg"', pkg, pkg)
    if opts.source ~= false then
      sources[#sources + 1] = string.format('[[specs.source]]\ntype = "package"\npackage = %q\npath = "docs"\n', pkg)
    end
  end
  sources[#sources + 1] = '[[specs.source]]\ntype = "directory"\npath = "docs"\n'
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[dependencies]\n' .. table.concat(deps, "\n")
    .. "\n\n" .. table.concat(sources, "\n"))
  local requires = {}
  for _, pkg in ipairs(opts.packages or { alias }) do requires[#requires + 1] = string.format('require(%q).check()', pkg) end
  fs.write(proj .. "/proofs/repo_test.lua", table.concat(requires, "\n") .. "\n" .. (opts.extra or ""))
  return proj
end

local function prova_in(dir, args)
  return shell.run(prova.bin .. " " .. args, { cwd = dir, merge_stderr = true, env = { PROVA_VAR_DIR = "" } })
end

prova.test("a consumer attests a package's claim through the package's own proof, written with plain covers", {
  proves = "a standards package's generated proofs back its claims in the consumer's attest",
}, function(t)
  local proj = consumer(t)
  t:expect(prova_in(proj, "").code):equals(0)
  local a = prova_in(proj, "attest std:docs/standards.md#go-vet")
  t:expect(a.code, a.stdout):equals(0)
  t:expect(a.stdout):contains("attested — repo_test › std: go vet passes ran and passed")
end)

prova.test("the same package, run in its own repository, binds its proof to its own claim unqualified", {
  proves = "one proof, one address, both places: the package's own suite is unchanged",
}, function(t)
  local proj = consumer(t)
  local own = proj .. "/std-pkg"
  fs.mkdir(own .. "/proofs")
  fs.write(own .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[dependencies]\nstd = "."\n\n'
    .. '[[specs.source]]\ntype = "directory"\npath = "docs"\n')
  fs.write(own .. "/proofs/self_test.lua", 'require("std").check()\n')
  t:expect(prova_in(own, "").code):equals(0)
  local a = prova_in(own, "attest docs/standards.md#go-vet")
  t:expect(a.code, a.stdout):equals(0)
  t:expect(a.stdout):never():contains("std:docs")
end)

prova.test("a package claim no proof covers is owed in the consumer, by its package address", function(t)
  local proj = consumer(t)
  local r = prova_in(proj, "owed")
  t:expect(r.stdout):contains("UNPROVEN  std:docs/standards.md#tidy")
  t:expect(r.stdout, "the covered claim is not owed"):never():contains("std:docs/standards.md#go-vet")
end)

prova.test("promoting a package's item is refused, naming the package's repository", function(t)
  local proj = consumer(t)
  local r = prova_in(proj, "specs promote std:docs/standards.md#tidy")
  t:expect(r.code):never():equals(0)
  t:expect(r.stdout):contains("promote it in `std`'s own repository")
end)

prova.test("a package address with no package source dangles, naming the source entry that would bind it", function(t)
  local proj = consumer(t, { source = false })
  local r = prova_in(proj, "owed")
  t:expect(r.stdout):contains("DANGLING  std:docs/standards.md#go-vet")
  t:expect(r.stdout):contains('add [[specs.source]] type = "package", package = "std", path = "docs"')
end)

prova.test("two packages with the same doc and anchor don't collide: their addresses differ by package", function(t)
  local proj = consumer(t, { packages = { "alpha", "beta" } })
  t:expect(prova_in(proj, "").code):equals(0)
  local r = prova_in(proj, "attest")
  t:expect(r.stdout):contains("ATTESTED  alpha:docs/standards.md#go-vet  — repo_test › alpha: go vet passes")
  t:expect(r.stdout):contains("ATTESTED  beta:docs/standards.md#go-vet  — repo_test › beta: go vet passes")
end)

prova.test("a consumer test made through a package's helper binds to the consumer's own claim", {
  proves = "attribution follows the declaring code, but a consumer's own address always wins (H m/81628)",
}, function(t)
  local proj = consumer(t, { extra = 'require("std").helper("the consumer\'s rule", "docs/mine.md#own")\n' })
  fs.write(proj .. "/docs/mine.md", "<!-- claim: own -->\nThe consumer's own rule.\n")
  t:expect(prova_in(proj, "").code):equals(0)
  local a = prova_in(proj, "attest docs/mine.md#own")
  t:expect(a.code, a.stdout):equals(0)
  t:expect(prova_in(proj, "owed").stdout):never():contains("std:docs/mine.md")
end)

prova.test("a package source named like an external scheme is refused, naming the clash", function(t)
  local proj = consumer(t, { alias = "jira" })
  local r = prova_in(proj, "owed")
  t:expect(r.code):never():equals(0)
  t:expect(r.stdout):contains("which is also an external scheme")
end)

-- One reader on every face (H m/82058): a package's claim reads the same through the CLI and MCP,
-- by its bare id and in the specs lane. Two faces giving two answers for one act is the defect.
local function mcp_calls(t, dir, calls)
  local sess = stdio.spawn(t, { cmd = { prova.bin, "mcp" }, cwd = dir, env = { PROVA_VAR_DIR = "" },
    framing = "line", codec = "json" })
  sess:send({ jsonrpc = "2.0", id = 1, method = "initialize", params = {
    protocolVersion = "2024-11-05", capabilities = {}, clientInfo = { name = "proof", version = "0" } } })
  sess:recv({ where = { id = 1 }, timeout = "60s" })
  sess:send({ jsonrpc = "2.0", method = "notifications/initialized" })
  local out = {}
  for i, c in ipairs(calls) do
    local id = i + 1
    sess:send({ jsonrpc = "2.0", id = id, method = "tools/call", params = { name = c[1], arguments = c[2] } })
    local resp = sess:recv({ where = { id = id }, timeout = "120s" })
    out[i] = json.decode(resp.result.content[1].text)
  end
  sess:eof()
  sess:wait({ timeout = "60s" })
  return out
end

prova.test("a package claim reads the same on the CLI and over MCP: by bare id, and in the specs lane", {
  proves = "an agent's attest and specs over MCP see the package claims the CLI sees",
}, function(t)
  local proj = consumer(t)
  t:expect(prova_in(proj, "").code):equals(0)

  local cli = prova_in(proj, "attest go-vet")
  t:expect(cli.code, cli.stdout):equals(0)
  t:expect(cli.stdout, "the bare id resolves to the package's claim"):contains("attest std:docs/standards.md#go-vet")
  t:expect(prova_in(proj, "specs").stdout, "the CLI lane lists it"):contains("std:docs/standards.md#tidy")

  local mcp = mcp_calls(t, proj, { { "attest", { address = "go-vet" } }, { "specs", {} } })
  t:expect(mcp[1].address):equals("std:docs/standards.md#go-vet")
  t:expect(mcp[1].verdict):equals("attested")
  t:expect(json.encode(mcp[2]), "the MCP lane lists it"):contains("std:docs/standards.md#tidy")
end)

prova.test("an unreadable own doc is said, never read as no own claims", {
  requires = { "unix" },
  proves = "a helper-made consumer test can't silently dangle because the consumer's own docs failed to scan",
}, function(t)
  local proj = consumer(t)
  t:expect(prova_in(proj, "").code):equals(0)
  fs.write(proj .. "/docs/locked.md", "<!-- claim: own -->\nThe consumer's own rule.\n")
  shell.run({ "chmod", "000", proj .. "/docs/locked.md" }, { check = true })
  local r = prova_in(proj, "attest std:docs/standards.md#go-vet")
  shell.run({ "chmod", "644", proj .. "/docs/locked.md" })
  t:expect(r.code):never():equals(0)
  t:expect(r.stdout, "names the own doc it couldn't read"):contains("locked.md")
end)
