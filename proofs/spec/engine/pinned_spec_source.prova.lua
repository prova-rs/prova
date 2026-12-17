-- Pages kept outside the repository (docs/design/pinned-specs.md). The stand-in stores are directories the `fetch`
-- commands print a file of: `by-digest/<sha256>` and `by-version/<page>/<version>`. Every child has its own cache.

local DOC = "docs/design/pinned-specs.md"
local POOL = "docs/specs/POOL.md"
local TEXT = "# Pool\n\n<!-- claim: never-preempts -->\nThe pool never preempts a lease.\n\n<!-- backlog: shrinks -->\nIt shrinks.\n"

--- A package that pins POOL.md and covers one of its claims; `opts` changes one thing at a time.
local function package(t, opts)
  opts = opts or {}
  local root = t:tempdir()
  local p = { root = root, sha = hash.sha256(opts.text or TEXT) }
  for _, dir in ipairs({ "pkg/proofs", "by-digest", "by-version/pool" }) do fs.mkdir(root .. "/" .. dir) end
  if opts.by_digest ~= false then fs.write(root .. "/by-digest/" .. p.sha, opts.by_digest or opts.text or TEXT) end
  if opts.by_version ~= false then fs.write(root .. "/by-version/pool/v7", opts.by_version or opts.text or TEXT) end
  fs.write(root .. "/pkg/prova.toml", ([==[
[run]
proofs = ["proofs"]

[[specs.source]]
type = "pinned"
pins = "specs.toml"
fetch = %s
%s]==]):format(opts.fetch or ('[["cat", "%s/by-digest/{sha256}"], ["cat", "%s/by-version/{page}/{version}"]]'):format(root, root),
    opts.manifest or ""))
  fs.write(root .. "/pkg/specs.toml", opts.pins and opts.pins(p.sha)
    or ('schema = 1\n\n[pages]\n"%s" = { page = "pool", version = "v7", from = "v6", sha256 = "%s" }\n'):format(POOL, p.sha))
  fs.write(root .. "/pkg/proofs/pool.prova.lua",
    ('prova.test("a lease is kept", { covers = "%s#never-preempts" }, function(t) end)\n'):format(POOL))
  function p.prova(args, apart)
    return shell.run({ prova.bin, table.unpack(args) }, { cwd = root .. "/pkg", merge_stderr = not apart, timeout = "120s",
      env = { XDG_CACHE_HOME = root .. "/cache", PROVA_VAR_DIR = "" } })
  end
  p.copy = root .. "/pkg/.prova/var/specs/" .. POOL
  return p
end

prova.test("a proof covers a pinned page's claim as it covers a file's, and the cache then needs no store", {
  requires = { "unix" }, covers = { DOC .. "#pinned-page-is-judged-by-its-digest", DOC .. "#pinned-readable-copies" },
}, function(t)
  local p = package(t)
  t:expect(p.prova({}).code):equals(0)
  local a = p.prova({ "attest", POOL .. "#never-preempts" })
  t:expect(a.code, a.stdout):equals(0)
  t:expect(a.stdout):contains("a lease is kept")
  t:expect(p.prova({ "specs" }).stdout, "its backlog too"):contains(POOL .. "#shrinks")
  fs.remove_all(p.root .. "/by-digest")
  fs.remove_all(p.root .. "/by-version")
  t:expect(p.prova({ "attest", POOL .. "#never-preempts" }).code, "the stores are gone, and this machine holds it"):equals(0)
end)

prova.test("the readable copy is written again when changed, never read, and goes with its pin", {
  requires = { "unix" }, covers = DOC .. "#pinned-readable-copies",
}, function(t)
  local p = package(t)
  t:expect(p.prova({ "specs" }).code):equals(0)
  t:expect(fs.read(p.copy)):equals(TEXT)
  fs.remove_all(p.copy)
  fs.write(p.copy, "<!-- claim: planted -->\nA hand's edit.\n")
  local r = p.prova({ "specs" })
  t:expect(r.stdout, "the edit is not read"):never():contains("planted")
  t:expect(fs.read(p.copy), "and is written over"):equals(TEXT)
  fs.write(p.root .. "/pkg/specs.toml", "schema = 1\n\n[pages]\n")
  t:expect(p.prova({ "specs" }).code):equals(0)
  t:expect(fs.exists(p.copy), "no pin, no copy"):is_false()
end)

local MISSES = {
  { case = "every place is down", opts = { by_digest = false, by_version = false }, code = 2,
    says = { "infra: " .. POOL .. " (page pool, version v7", "by-digest/{sha256}", "by-version/{page}/{version}" } },
  { case = "a damaged store, and the next place has the page", opts = { by_digest = "rotten" }, code = 0,
    says = { "that store is damaged" } },
  { case = "a damaged store and no other place", opts = { by_digest = "rotten", by_version = false }, code = 2,
    says = { "infra:", "that store is damaged" } },
  { case = "the version has other bytes", opts = { by_digest = false, by_version = "another text" }, code = 1,
    says = { "the pin is wrong" } },
  { case = "a place that answers nothing and says it had", opts = { fetch = '[["true", "{sha256}"]]' }, code = 2,
    says = { "answered nothing" } },
  { case = "a place whose program isn't here", opts = { fetch = '[["no-such-program-anywhere", "{sha256}"]]' }, code = 2,
    says = { "could not start" } },
  { case = "no place at all", opts = { fetch = "[]" }, code = 2, says = { "no `fetch` command" } },
}
for _, case in ipairs(MISSES) do
  prova.test("a miss is the host's, a wrong pin is red: " .. case.case, {
    requires = { "unix" }, covers = { DOC .. "#pinned-miss-is-the-hosts", DOC .. "#pinned-wrong-digest-is-red" },
  }, function(t)
    local r = package(t, case.opts).prova({ "specs" })
    t:expect(r.code, r.stdout):equals(case.code)
    for _, words in ipairs(case.says) do t:expect(r.stdout):contains(words) end
  end)
end

prova.test("a digest that is another version's is red where its bytes are already at hand", {
  requires = { "unix" },
  covers = { DOC .. "#pinned-version-is-checked-once", DOC .. "#pinned-wrong-digest-is-red" },
}, function(t)
  local p = package(t)
  local function pin(version)
    fs.write(p.root .. "/pkg/specs.toml",
      ('schema = 1\n\n[pages]\n"%s" = { page = "pool", version = "%s", sha256 = "%s" }\n'):format(POOL, version, p.sha))
    return p.prova({ "specs" })
  end
  fs.write(p.root .. "/by-version/pool/v8", TEXT .. "One more line.\n")
  local fresh = pin("v8")
  t:expect(fresh.code, "the place asked by digest has the bytes: " .. fresh.stdout):equals(1)
  t:expect(fresh.stdout):contains("the pin is wrong")
  t:expect(pin("v7").code, "its own version"):equals(0)
  local warm = pin("v8")
  t:expect(warm.code, "this machine's cache has them: " .. warm.stdout):equals(1)
  t:expect(warm.stdout):contains("the pin is wrong")
end)

prova.test("a version no place answers for is used and said, and checked once a place does", {
  requires = { "unix" }, covers = DOC .. "#pinned-version-is-checked-once",
}, function(t)
  local p = package(t, { by_version = false })
  local r = p.prova({ "specs" })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("that they are this version's wasn't checked")
  fs.write(p.root .. "/by-version/pool/v7", TEXT)
  t:expect(p.prova({ "specs" }).stdout, "checked now"):never():contains("wasn't checked")
  fs.remove_all(p.root .. "/by-version/pool/v7")
  t:expect(p.prova({ "specs" }).stdout, "and remembered"):never():contains("wasn't checked")
end)

prova.test("every gate and report over the claims says the host's code, not red, when the page can't be read", {
  requires = { "unix" }, covers = DOC .. "#pinned-miss-is-the-hosts",
}, function(t)
  local p = package(t, { by_digest = false, by_version = false })
  for _, verb in ipairs({ { "attest" }, { "attest", "never-preempts" }, { "owed" }, { "specs" }, { "specs", "promote", "shrinks" } }) do
    local r = p.prova(verb)
    t:expect(r.code, table.concat(verb, " ") .. ": " .. r.stdout):equals(2)
  end
end)

prova.test("bytes this machine's cache holds under another digest are fetched again, never used", {
  requires = { "unix" }, covers = DOC .. "#pinned-page-is-judged-by-its-digest",
}, function(t)
  local p = package(t)
  t:expect(p.prova({ "specs" }).code):equals(0)
  local held = p.root .. "/cache/prova/specs/" .. p.sha
  t:expect(fs.read(held)):equals(TEXT)
  fs.remove_all(held)
  fs.write(held, "<!-- claim: planted -->\nRotten.\n")
  t:expect(p.prova({ "specs" }).stdout):never():contains("planted")
  t:expect(fs.read(held)):equals(TEXT)
end)

prova.test("a pinned page is promoted and captured where it is kept, never from here", {
  requires = { "unix" }, covers = DOC .. "#pinned-page-is-changed-where-it-is-kept",
}, function(t)
  local p = package(t, { manifest = '\n[[specs.source]]\ntype = "directory"\npath = "docs"\n' })
  fs.mkdir(p.root .. "/pkg/docs")
  for _, id in ipairs({ "shrinks", POOL .. "#shrinks" }) do
    local r = p.prova({ "specs", "promote", id })
    t:expect(r.code, r.stdout):equals(78)
    t:expect(r.stdout):contains("is a pinned page")
  end
  local r = p.prova({ "specs", "capture", "new-id", "It grows.", "--file", POOL })
  t:expect(r.code):never():equals(0)
  t:expect(r.stdout):contains("is a pinned page")
  t:expect(fs.exists(p.root .. "/pkg/" .. POOL), "and nothing was written"):is_false()
end)

prova.test("a file beside its page agrees with it, and its claims count once", {
  requires = { "unix" }, covers = DOC .. "#pinned-file-beside-page-agrees",
}, function(t)
  local p = package(t, { manifest = '\n[[specs.source]]\ntype = "directory"\npath = "docs"\n' })
  fs.mkdir(p.root .. "/pkg/docs/specs")
  fs.write(p.root .. "/pkg/" .. POOL, TEXT)
  local r = p.prova({ "specs", "--claims" })
  t:expect(r.code, r.stdout):equals(0)
  local _, n = r.stdout:gsub("#never%-preempts", "")
  t:expect(n, r.stdout):equals(1)
  t:expect(p.prova({ "attest", "never-preempts" }).stdout, "a bare id is not ambiguous"):never():contains("ambiguous")
  fs.write(p.root .. "/pkg/" .. POOL, TEXT .. "One more line.\n")
  r = p.prova({ "specs" })
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):contains("the file " .. POOL .. " is still here")
end)

local REFUSED = {
  { case = "a schema from a newer prova", pins = function() return "schema = 2\n" end, says = "schema 2; this prova reads schema 1" },
  { case = "no schema", pins = function() return "[pages]\n" end, says = "start it with `schema = 1`" },
  { case = "an address that leaves the package", pins = function(sha)
      return ('schema = 1\n[pages]\n"../up.md" = { sha256 = "%s" }\n'):format(sha) end, says = "package-relative path" },
  { case = "a digest cut short", pins = function() return 'schema = 1\n[pages]\n"a.md" = { sha256 = "abc" }\n' end,
    says = "64 lowercase hex" },
  { case = "a page that would read as an option", pins = function(sha)
      return ('schema = 1\n[pages]\n"a.md" = { page = "--all", version = "v", sha256 = "%s" }\n'):format(sha) end,
    says = "doesn't start with `-`" },
  { case = "a command that asks for nothing", fetch = '[["cat", "everything"]]', says = "must say `{sha256}`" },
  { case = "a command that asks for a page at no version", fetch = '[["cat", "{page}"]]', says = "`{version}`" },
}
for _, case in ipairs(REFUSED) do
  prova.test("a pins file or fetch command that can't be meant is refused by name: " .. case.case, {
    requires = { "unix" },
  }, function(t)
    local r = package(t, { pins = case.pins, fetch = case.fetch }).prova({ "specs" })
    t:expect(r.code, r.stdout):equals(78)
    t:expect(r.stdout):contains(case.says)
  end)
end

prova.test("a key a newer tool wrote in a pin is said and skipped", { requires = { "unix" } }, function(t)
  local r = package(t, { pins = function(sha)
    return ('schema = 1\n[pages]\n"%s" = { sha256 = "%s", kept = "twice" }\n'):format(POOL, sha) end }).prova({ "specs" })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("`kept` is not a key this prova reads")
end)

prova.test("prova specs fetch prints the path of the checked bytes, by digest or by version", {
  requires = { "unix" }, covers = { DOC .. "#pinned-miss-is-the-hosts", DOC .. "#pinned-wrong-digest-is-red" },
}, function(t)
  local p = package(t, { by_digest = false })
  local function fetch(...) return p.prova({ "specs", "fetch", ... }, true) end
  t:expect(fetch(p.sha).code, "no store has it by digest, and no version was named"):equals(2)
  t:expect(fetch(hash.sha256("other"), "--page", "pool", "--version", "v7").code, "that version has other bytes"):equals(1)
  local r = fetch(p.sha, "--page", "pool", "--version", "v7")
  t:expect(r.code, r.stdout):equals(0)
  t:expect(fs.read((r.stdout:gsub("%s+$", "")))):equals(TEXT)
  t:expect(fetch(p.sha, "--page", "pool").code, "half an address"):equals(78)
  t:expect(fetch(p.sha).stdout, "and then by digest, from this machine's cache"):equals(r.stdout)
end)

--- A store asked by digest that has `sha`'s bytes, holds none (exit 4) or is down (exit 9), by the files beside it.
local STORE = [==[[["sh", "-c", "test ! -e $1/down || exit 9; test -e $1/by-digest/$0 || exit 4; cat $1/by-digest/$0", "{sha256}", "%s"]]]==]

prova.test("specs fetch --kept is the store's own word, never this machine's copy", {
  requires = { "unix" }, covers = DOC .. "#pinned-kept-is-the-stores-word",
}, function(t)
  local root
  local p = package(t, { fetch = '[["sh", "-c", "exit 1", "{sha256}"]]' })
  root = p.root
  local function manifest(absent)
    fs.write(root .. "/pkg/prova.toml", ('[run]\nproofs = ["proofs"]\n\n[[specs.source]]\ntype = "pinned"\n'
      .. 'pins = "specs.toml"\nfetch = %s\n%s'):format(STORE:format(root), absent))
  end
  local function kept(...)
    local r = p.prova({ "specs", "fetch", p.sha, "--kept", ... })
    return r.code, r.stdout
  end
  manifest("absent_code = 4\n")
  local code, said = kept()
  t:expect(code, said):equals(0)
  t:expect(said):contains("kept " .. p.sha)
  t:expect(fs.exists(root .. "/cache/prova/specs/" .. p.sha), "asking keeps no copy"):is_false()

  t:expect(p.prova({ "specs", "fetch", p.sha }).code, "this machine has a copy now"):equals(0)
  fs.remove_all(root .. "/by-digest/" .. p.sha)
  code, said = kept()
  t:expect(code, "the store lost it: " .. said):equals(1)
  t:expect(said):contains("absent: " .. p.sha)

  fs.write(root .. "/down", "")
  code, said = kept()
  t:expect(code, "a store that is down: " .. said):equals(2)
  t:expect(said):contains("unread: ")
  fs.remove_all(root .. "/down")

  fs.write(root .. "/by-digest/" .. p.sha, "rotten")
  code, said = kept()
  t:expect(code, "a damaged store: " .. said):equals(2)
  t:expect(said):contains("that store is damaged")
  fs.remove_all(root .. "/by-digest/" .. p.sha)

  manifest("")
  code, said = kept()
  t:expect(code, "with no absent_code, no failure is an absence: " .. said):equals(2)
end)

prova.test("specs fetch --kept with no store to ask, or words it can't mean, is refused by name", {
  requires = { "unix" }, covers = DOC .. "#pinned-kept-is-the-stores-word",
}, function(t)
  local by_version = package(t, { fetch = '[["cat", "{page}", "{version}"]]' })
  local r = by_version.prova({ "specs", "fetch", by_version.sha, "--kept" })
  t:expect(r.code, r.stdout):equals(78)
  t:expect(r.stdout):contains("asks by `{sha256}` alone")
  r = by_version.prova({ "specs", "fetch", by_version.sha, "--kept", "--page", "pool", "--version", "v7" })
  t:expect(r.code, r.stdout):equals(78)
  t:expect(r.stdout):contains("--kept asks by digest alone")
end)
