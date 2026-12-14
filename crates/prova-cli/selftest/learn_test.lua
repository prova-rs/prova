--- THE PROOF FOR `prova learn` — written before the implementation existed (Proof-Driven
--- Development, applied to Prova itself; docs/plans/autodidact.md M1). Black-box: invoke the real
--- binary and hold the progressive-disclosure catalog to its contract:
---
---   * `prova learn` lists the topic catalog: `topic  one-line hook` rows, exit 0
---   * `prova learn <topic>` prints that topic, exit 0
---   * aliases resolve (`mocks` → `doubles`) — an intuitive name never bounces off our taxonomy
---   * an unknown topic is a usage error: exit 78 (EX_CONFIG), and the listing is shown so the next call works
---   * topics with dynamic slots render THIS project's facts when run inside one, and degrade to
---     an imperative pointer (`prova init`) when there is no manifest
---
--- The binary under test is `prova.bin` (the runtime injects it); the launcher
--- (tests/selftest.rs) sets PROVA_FIXTURES.

local prova_bin = assert(prova.bin, "prova.bin not injected by the runtime")
local fixtures = assert(os.getenv("PROVA_FIXTURES"), "PROVA_FIXTURES not set")

local function learn(args, opts)
  return shell.run(prova_bin .. " learn " .. (args or ""), opts)
end

prova.group("prova learn", function(g)
  g:test("no args lists the topic catalog with one-line hooks", function(t)
    local r = learn("")
    t:expect(r.code):equals(0)
    -- The seed topics, each present as a listing row.
    t:expect(r.stdout):contains("pdd")
    t:expect(r.stdout):contains("project")
    t:expect(r.stdout):contains("init")
    t:expect(r.stdout):contains("doubles")
  end)

  g:test("a topic prints doctrine in the agent register", function(t)
    local r = learn("pdd")
    t:expect(r.code):equals(0)
    -- The one-line thesis, and the iteration verb an agent must know.
    t:expect(r.stdout):contains("proof")
    t:expect(r.stdout):contains("--last-failed")
  end)

  g:test("aliases resolve: `mocks` and `containers` are the doubles topic", function(t)
    local canonical = learn("doubles")
    t:expect(canonical.code):equals(0)
    for _, alias in ipairs({ "mocks", "containers" }) do
      local r = learn(alias)
      t:expect(r.code, alias .. " resolves"):equals(0)
      t:expect(r.stdout, alias .. " prints the doubles topic"):equals(canonical.stdout)
    end
  end)

  g:test("an unknown topic is a usage error that shows the catalog", function(t)
    local r = learn("definitely-not-a-topic")
    t:expect(r.code):equals(78)
    t:expect(r.stderr):contains("definitely-not-a-topic")
    -- The listing rides along so the agent's NEXT call is right.
    t:expect(r.stderr):contains("pdd")
  end)

  g:test("doubles teaches the shipped mocking surface", function(t)
    local r = learn("doubles")
    t:expect(r.code):equals(0)
    t:expect(r.stdout):contains("http.mock")
  end)

  g:test("the full taxonomy is served, one screen each", function(t)
    local listing = learn("")
    for _, topic in ipairs({ "pdd", "promises", "project", "init", "authoring", "fixtures", "doubles",
                             "proxies", "drivers", "topologies", "packages", "package-authoring",
                             "running", "mcp" }) do
      t:expect(listing.stdout, "listed: " .. topic):contains(topic)
      -- In a fixture's project: `project` lists what the package it's asked in has, so run from this repository it
      -- grew a line with each local package added here, and the limit judged the repository, not the topic.
      local r = learn(topic, { cwd = fixtures .. "/mcp-project" })
      t:expect(r.code, topic .. " renders"):equals(0)
      t:expect(#prova.parse.lines(r.stdout), topic .. " stays one-screen-ish"):lte(90)
    end
  end)

  g:test("unshipped surface is taught as unshipped", function(t)
    -- The proxies topic exists to PREVENT reaching for vapor — its first lines must say so.
    local r = learn("proxies")
    t:expect(r.code):equals(0)
    t:expect(r.stdout):contains("not a shipped surface")
  end)

  g:test("promises teaches the burndown loop, and pdd routes to it", function(t)
    -- The lifecycle an agent must know without reading a plan doc: author ahead, flagged;
    -- enumerate; drive strict; graduation is forced.
    local r = learn("promises")
    t:expect(r.code):equals(0)
    t:expect(r.stdout):contains("prova tests --promises")
    t:expect(r.stdout):contains("--due")
    t:expect(r.stdout):contains("change `promises` to")
    t:expect(r.stdout):contains("proves")
    -- The practice topic routes here: sensing an unimplemented contract should lead to a spec.
    t:expect(learn("pdd").stdout):contains("prova learn promises")
    -- Intuitive names resolve: what other harnesses call this lands on our doctrine.
    for _, alias in ipairs({ "burndown", "xfail", "pending" }) do
      t:expect(learn(alias).stdout, alias .. " → specs"):equals(r.stdout)
    end
  end)

  g:test("the three-postures cross-references hold", function(t)
    t:expect(learn("drivers").stdout):contains("doubles")
    t:expect(learn("topologies").stdout):contains("ctx.network")
    t:expect(learn("mcp").stdout):contains("up")
  end)

  g:test("init renders the archetype catalog dynamically", function(t)
    local r = learn("init")
    t:expect(r.code):equals(0)
    -- The built-in catalog entries surface in the topic — computed, not hand-written.
    t:expect(r.stdout):contains("default")
    t:expect(r.stdout):contains("package")
  end)

  g:test("project renders THIS package's facts inside a package", function(t)
    -- fixtures/mcp-project declares `proofs = ["tests"]` — the rendered topic must say so.
    local r = learn("project", { cwd = fixtures .. "/mcp-project" })
    t:expect(r.code):equals(0)
    t:expect(r.stdout):contains("tests")
    t:expect(r.stdout):contains("prova.toml")
  end)

  g:test("project degrades imperatively with no manifest in reach", function(t)
    local r = learn("project", { cwd = fs.tempdir() })
    t:expect(r.code):equals(0)
    t:expect(r.stdout):contains("prova init")
  end)
end)

prova.group("project-provided context (manifest `context`)", function(g)
  local project = fixtures .. "/context-project"

  g:test("declared docs ride the same catalog, hooked by their title line", function(t)
    local r = learn("", { cwd = project })
    t:expect(r.code):equals(0)
    t:expect(r.stdout):contains("ctx:conventions")
    t:expect(r.stdout):contains("how proofs are written in THIS repo")
    -- A declared-but-missing doc is LOUD in the listing, never silently absent.
    t:expect(r.stdout):contains("ctx:gone")
    t:expect(r.stdout):contains("missing")
  end)

  g:test("a context topic prints the file verbatim", function(t)
    local r = learn("ctx:conventions", { cwd = project })
    t:expect(r.code):equals(0)
    t:expect(r.stdout):contains("cross-check the ledger table")
  end)

  g:test("reading a declared-but-missing doc is an error naming the path", function(t)
    local r = learn("ctx:gone", { cwd = project })
    t:expect(r.code):equals(78)
    t:expect(r.stderr):contains("docs/gone.md")
  end)

  g:test("outside a package, ctx topics don't exist", function(t)
    local r = learn("ctx:conventions", { cwd = fs.tempdir() })
    t:expect(r.code):equals(78)
  end)
end)

prova.group("prova skill routes to learn", function(g)
  g:test("the skill teaches the discovery moves", function(t)
    local r = shell.run(prova_bin .. " skill")
    t:expect(r.code):equals(0)
    -- The entry point must route: depth lives behind `prova learn`, and the skill says so.
    t:expect(r.stdout):contains("prova learn")
  end)

  g:test("the skill's manifest facts are current", function(t)
    local r = shell.run(prova_bin .. " skill")
    -- Regression pin: the skill once said `[run] paths`; the manifest key is `proofs`.
    t:expect(r.stdout):contains("[run] proofs")
    t:expect(r.stdout):never():contains("[run] paths")
  end)

  g:test("the skill carries the spec inclination — author ahead, burn down what's open", function(t)
    -- An agent that reads ONLY the skill (or gets it as MCP instructions) must leave knowing
    -- the executable-backlog move and its verbs.
    local r = shell.run(prova_bin .. " skill")
    t:expect(r.stdout):contains('promises = "reason')
    t:expect(r.stdout):contains("prova tests --promises")
    t:expect(r.stdout):contains("prova tests burndown")
    t:expect(r.stdout):contains("prova learn promises")
  end)
end)
