--- One spelling, one meaning (docs/design/registry.md#update-flag-means-cached-assets): -U
--- refreshes the cached assets the invocation touches — git package sources on a run, the
--- registry cache on its verbs, the archetype checkout on `prova init` — and never the [runner]
--- provision, which carries its own distrust flag (proven in manifest/runner_provision_test).
--- The runtime force-update inside archetect is upstream's (v3.4.3, where with_force_update
--- shipped); prova's half is that every door accepts the flag and teaches the one meaning.

prova.test("every door accepts -U and teaches the one meaning", {
  covers = "docs/design/registry.md#update-flag-means-cached-assets",
  proves = "the flag rotted by accretion — three refreshes wearing one spelling, plus a subject rebuild that was never a cache — so the contract is taught at each door: the run's help scopes -U to cached assets and points the provision elsewhere; init's help names the archetype cache; and init ACCEPTS the flag instead of erroring on it",
}, function(t)
  local dir = t:tempdir()

  local help = shell.run(prova.bin .. " --help", { cwd = dir, merge_stderr = true })
  t:expect(help.stdout, "-U is scoped to cached assets"):contains("refresh cached assets")
  t:expect(help.stdout, "…and explicitly not the subject"):contains("never the [runner] provision")
  t:expect(help.stdout, "the provision's own flag exists"):contains("--reprovision")

  local init_help = shell.run(prova.bin .. " init --help", { cwd = dir, merge_stderr = true })
  t:expect(init_help.stdout, "init teaches its -U"):contains("-U/--update")
  t:expect(init_help.stdout, "…as archetype-cache distrust"):contains("re-probes the source")

  -- The flag parses on init (offline keeps this hermetic): the failure, if any, is about the
  -- catalog or the key — never about -U being unknown.
  local r = shell.run(prova.bin .. " init no-such-archetype -U --offline --headless",
    { cwd = dir, merge_stderr = true })
  t:expect(r.stdout, "the failure is about the key — -U parsed as a knob, not a stranger")
    :contains('unknown init key "no-such-archetype"')
  t:expect(r.stdout, "nothing blames the flag"):never():contains("-U")
end)

-- ── The registry index is a cached asset `prova init` touches ─────────────────────────────────
-- A git registry served from a local `file://` repository, with a sandboxed config and cache: the
-- entry for `widget` moves from one archetype to another, as a release moves `latest`, and each render
-- shows which one it reached by the proof file that lands. Nothing here reaches a network.

--- A git registry serving `widget`, and the two archetypes its entry can name.
local function git_registry(t)
  local root = t:tempdir()
  local function sh(argv, cwd)
    local r = shell.run(argv, { cwd = cwd, merge_stderr = true })
    t:expect(r.code, table.concat(argv, " ") .. ":\n" .. (r.stdout or "")):equals(0)
  end
  for _, marker in ipairs({ "acme", "rival" }) do
    local dir = root .. "/" .. marker .. "-arch"
    fs.mkdir(dir .. "/contents/proofs")
    fs.write(dir .. "/archetype.yaml", '---\ndescription: "' .. marker .. '"\nrequires:\n  archetect: "3.0.0"\n')
    fs.write(dir .. "/archetype.lua", 'local context = Context.new()\ndirectory.render("contents", context)\n')
    fs.write(dir .. "/contents/prova.toml", '[run]\nproofs = ["proofs"]\n')
    fs.write(dir .. "/contents/proofs/" .. marker .. "_test.lua",
      'prova.test("' .. marker .. '", function(t) t:expect(1):equals(1) end)\n')
  end
  local src = root .. "/registry"
  fs.mkdir(src .. "/archetypes")
  sh({ "git", "init", "-q", "-b", "main", src })
  local git = { "git", "-C", src, "-c", "user.name=prova", "-c", "user.email=prova@example.com",
    "-c", "commit.gpgsign=false" }
  local reg = {}
  --- Register `widget` as the archetype `marker` names: a release moving the entry.
  function reg.publish(marker)
    fs.write(src .. "/archetypes/widget.toml", string.format(
      'schema = 1\nname = "widget"\nrepo = "%s/%s-arch"\ndescription = "a widget"\n', root, marker))
    local add = { table.unpack(git) }
    for _, a in ipairs({ "add", "-A" }) do add[#add + 1] = a end
    sh(add)
    local commit = { table.unpack(git) }
    for _, a in ipairs({ "commit", "-q", "-m", marker }) do commit[#commit + 1] = a end
    sh(commit)
  end
  fs.mkdir(root .. "/config/prova")
  fs.write(root .. "/config/prova/config.toml",
    '[[registries]]\nname = "prova-rs"\nsource = "file://' .. src .. '"\n')
  local renders = 0
  --- `prova init widget <flags>` into a fresh directory: the result and which archetype landed.
  function reg.init(flags)
    renders = renders + 1
    local dest = root .. "/render-" .. renders
    fs.mkdir(dest)
    local r = shell.run(prova.bin .. " init widget --headless --no-ide " .. (flags or ""), {
      cwd = dest, merge_stderr = true,
      env = { XDG_CONFIG_HOME = root .. "/config", XDG_CACHE_HOME = root .. "/cache" },
    })
    local landed = (fs.exists(dest .. "/proofs/acme_test.lua") and "acme")
      or (fs.exists(dest .. "/proofs/rival_test.lua") and "rival") or nil
    return r, landed
  end
  --- Take the registry's remote away: a render that reaches for it fails.
  function reg.unreachable()
    sh({ "mv", src, src .. "-gone" })
  end
  return reg
end

prova.test("a render reaches a release registered since the last render, with -U or without", {
  covers = "docs/design/registry.md#update-flag-means-cached-assets",
  requires = { "git" },
}, function(t)
  local reg = git_registry(t)
  reg.publish("acme")
  local r, landed = reg.init()
  t:expect(landed, "the first render:\n" .. r.stdout):equals("acme")

  -- Within the index's day-long freshness window: a render checks the remote anyway.
  reg.publish("rival")
  r, landed = reg.init()
  t:expect(landed, "a render after the entry moved:\n" .. r.stdout):equals("rival")

  reg.publish("acme")
  r, landed = reg.init("-U")
  t:expect(landed, "-U after the entry moved back:\n" .. r.stdout):equals("acme")

  -- Nothing moved: a render's check finds the index current and fetches nothing, and -U, which
  -- distrusts the cache, fetches it anyway.
  r = reg.init()
  t:expect(r.stdout, "an unchanged index is not fetched again"):never():contains("updating package file://")
  r = reg.init("-U")
  t:expect(r.stdout, "-U fetches the index even unchanged"):contains("updating package file://")
end)

prova.test("init --offline renders from the cached index and never reaches for the remote", {
  covers = "docs/design/registry.md#update-flag-means-cached-assets",
  requires = { "git" },
}, function(t)
  local reg = git_registry(t)
  reg.publish("acme")
  local r, landed = reg.init("--offline")
  t:expect(r.code ~= 0 and landed == nil, "offline with nothing cached rendered:\n" .. r.stdout):is_true()
  t:expect(r.stdout):contains("offline")

  r, landed = reg.init()
  t:expect(landed, "online, the index is cached:\n" .. r.stdout):equals("acme")
  reg.publish("rival")
  reg.unreachable()
  r, landed = reg.init("--offline")
  t:expect(r.code, "offline over the cached index:\n" .. r.stdout):equals(0)
  t:expect(landed, "the cached entry, not the moved one"):equals("acme")
end)

prova.test("a render whose index check fails uses the cached index and says so; -U errs", {
  covers = "docs/design/registry.md#update-flag-means-cached-assets",
  proves = "init checks the index on every render, and an index is pinned to no tag or rev, so a failed check (off the network, or a gate refusing the transport) would fail every render that has the index cached: it falls back to the cache, said once, unless -U named the remote",
  requires = { "git" },
}, function(t)
  local reg = git_registry(t)
  reg.publish("acme")
  local r, landed = reg.init()
  t:expect(landed, "online, the index is cached:\n" .. r.stdout):equals("acme")

  reg.publish("rival")
  reg.unreachable()
  r, landed = reg.init()
  t:expect(r.code, "a failed check over a cached index:\n" .. r.stdout):equals(0)
  t:expect(landed, "the cached entry, not the moved one"):equals("acme")
  t:expect(r.stdout, "the fallback is said"):contains("freshness check failed")
  t:expect(r.stdout, "…and said once"):never():matches("freshness check failed.*freshness check failed")

  r, landed = reg.init("-U")
  t:expect(r.code ~= 0 and landed == nil, "-U asked for the remote by name:\n" .. r.stdout):is_true()
end)
