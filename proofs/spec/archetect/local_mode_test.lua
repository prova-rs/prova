--- Local mode, archetect's `-l` in a proof: a git source whose repository name matches a directory
--- under the author's `locals.paths` renders from that checkout, never fetched. Asked per render
--- (`local = true`) or for the whole run (`prova --archetect-local`, which sets ARCHETECT_LOCAL as `-l` does),
--- and refused under CI. Each proof runs a child prova with its own archetect config and cache
--- (XDG_CONFIG_HOME, XDG_CACHE_HOME), so the author's real config is never read, and the git source
--- names a repository that doesn't exist, so a render that tried to fetch it would fail.

local SOURCE = "git@github.com:prova-probe/local-mode-probe.git"

local function world(t, render_opts, config)
  local root = t:tempdir()
  local checkout = root .. "/src/local-mode-probe"
  fs.mkdir(checkout .. "/contents")
  fs.write(checkout .. "/archetype.yaml", '---\ndescription: "local probe"\nrequires:\n  archetect: "3.0.0"\n')
  fs.write(checkout .. "/archetype.lua", 'directory.render("contents", Context.new())\n')
  fs.write(checkout .. "/contents/FROM_LOCAL.md", "the local checkout\n")
  fs.mkdir(root .. "/config/archetect")
  fs.write(root .. "/config/archetect/archetect.yaml",
    config or ("locals:\n  paths: [" .. root .. "/src]\n"))
  fs.mkdir(root .. "/cache")
  local proj = root .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/render_test.lua", string.format([[
prova.test("renders the probe", function(t)
  local out = archetect.render{ source = %q, destination = t:tempdir()%s }
  t:expect(out:file("FROM_LOCAL.md")):exists()
end)
]], SOURCE, render_opts))
  local env = "env -u CI -u ARCHETECT_LOCAL XDG_CONFIG_HOME=" .. root .. "/config XDG_CACHE_HOME=" .. root .. "/cache "
  return proj, env
end

local function run(proj, env, args)
  return shell.run(env .. prova.bin .. " " .. (args or ""), { cwd = proj, merge_stderr = true, timeout = "120s" })
end

prova.test("local = true renders a git source from the author's local checkout", {
  proves = "an archetype under development renders in a proof without pushing it",
}, function(t)
  local proj, env = world(t, ", ['local'] = true")
  local r = run(proj, env)
  t:expect(r.code, r.stdout):equals(0)
end)

prova.test("prova --archetect-local turns local mode on for every render in the run", function(t)
  local proj, env = world(t, "")
  local r = run(proj, env, "--archetect-local")
  t:expect(r.code, r.stdout):equals(0)
end)

prova.test("--local is still read as --archetect-local, for one release", function(t)
  local proj, env = world(t, "")
  local r = run(proj, env, "--local")
  t:expect(r.code, r.stdout):equals(0)
end)

prova.test("local mode is refused under CI, naming what to drop", function(t)
  local proj, env = world(t, ", ['local'] = true")
  local r = run(proj, env .. "CI=true ")
  t:expect(r.code):never():equals(0)
  t:expect(r.stdout):contains("local mode is refused in CI")
end)

prova.test("local mode with no locals.paths configured says where to set them", function(t)
  local proj, env = world(t, ", ['local'] = true", "answers: { x: 1 }\n")
  local r = run(proj, env)
  t:expect(r.code):never():equals(0)
  t:expect(r.stdout):contains("found no `locals.paths`")
end)

-- A local render proves code on one machine that no one pushed (H m/81621): the run's record names
-- what it rendered locally, and attest refuses that run as evidence, from the last run or a named
-- record alike.
local function claimed(proj)
  fs.mkdir(proj .. "/docs")
  fs.write(proj .. "/docs/render.md", "<!-- claim: renders -->\nThe probe renders.\n")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n\n[specs]\ndocs = ["docs"]\n')
  local body = fs.read(proj .. "/proofs/render_test.lua")
  fs.write(proj .. "/proofs/render_test.lua",
    (body:gsub('prova.test%("renders the probe", ', 'prova.test("renders the probe", { covers = "docs/render.md#renders" }, ')))
end

prova.test("a run that rendered locally is named on its record and refused as evidence", {
  proves = "a laptop's prova --archetect-local followed by prova attest can't attest a checkout no one can see",
}, function(t)
  local proj, env = world(t, "")
  claimed(proj)
  local rec = proj .. "/run.json"
  local r = run(proj, env, "--archetect-local --record " .. rec)
  t:expect(r.code, r.stdout):equals(0)
  t:expect(fs.read(rec), "the record names the source it rendered locally"):contains(SOURCE)

  local last = run(proj, env, "attest")
  t:expect(last.code, last.stdout):never():equals(0)
  t:expect(last.stdout):contains("rendered local checkouts (" .. SOURCE .. ")")
  t:expect(last.stdout):contains("not evidence")

  local named = run(proj, env, "attest --record " .. rec)
  t:expect(named.code, named.stdout):never():equals(0)
  t:expect(named.stdout):contains("rendered local checkouts")
end)

prova.test("the same claim attests from a run that rendered nothing locally", {
  proves = "the refusal is the local render's, not the project's: the control the refusal is measured against",
}, function(t)
  local proj, env = world(t, "")
  claimed(proj)
  fs.write(proj .. "/proofs/render_test.lua", [[
prova.test("renders the probe", { covers = "docs/render.md#renders" }, function(t)
  t:expect(1):equals(1)
end)
]])
  t:expect(run(proj, env).code):equals(0)
  local a = run(proj, env, "attest")
  t:expect(a.code, a.stdout):equals(0)
  t:expect(a.stdout):never():contains("rendered local checkouts")
end)

-- A local run's passes never reach a later run (H m/81652): none is filed for --reuse, and its
-- journal lends nothing to --resume. The package is git-tracked, so a run has a tree to key on,
-- and the render declares an input, so a pass would otherwise be filed.
local function tracked(proj)
  claimed(proj)
  local body = fs.read(proj .. "/proofs/render_test.lua")
  fs.write(proj .. "/proofs/render_test.lua",
    (body:gsub('{ covers = "docs/render.md#renders" }', '{ covers = "docs/render.md#renders", inputs = { "docs/render.md" } }')))
  shell.run({ "git", "init", "-q" }, { cwd = proj, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = proj, check = true })
end

prova.test("a local = true run files no pass for --reuse, so the next run renders again and attest still refuses", {
  requires = { "git" },
}, function(t)
  local proj, env = world(t, ", ['local'] = true")
  tracked(proj)
  env = env .. "PROVA_VAR_DIR= "
  t:expect(run(proj, env).code):equals(0)
  local again = run(proj, env, "--reuse")
  t:expect(again.code, again.stdout):equals(0)
  t:expect(again.stdout, "nothing was filed to carry"):contains("--reuse: 0 of 1 input-declared leaves carried forward")
  local a = run(proj, env, "attest")
  t:expect(a.code, a.stdout):never():equals(0)
  t:expect(a.stdout):contains("rendered local checkouts")
end)

prova.test("a local = true run's journal lends nothing to --resume", {
  requires = { "git" },
}, function(t)
  local proj, env = world(t, ", ['local'] = true")
  tracked(proj)
  env = env .. "PROVA_VAR_DIR= "
  local first = run(proj, env)
  t:expect(first.code, first.stdout):equals(0)
  t:expect(first.stdout, "the run says it records no tree, and why"):contains("rendered local checkouts (`local = true`)")
  local r = run(proj, env, "--resume")
  t:expect(r.stdout):never():contains("carried forward from")
end)

prova.test("--archetect-local refuses --reuse and --resume by name", {
  requires = { "git" },
}, function(t)
  local proj, env = world(t, "")
  tracked(proj)
  env = env .. "PROVA_VAR_DIR= "
  for _, flag in ipairs({ "--reuse", "--resume" }) do
    local r = run(proj, env, "--archetect-local " .. flag)
    t:expect(r.code, flag):never():equals(0)
    t:expect(r.stdout, flag):contains("renders checkouts no one pushed")
  end
end)

prova.test("a local = true run killed before it ends still lends nothing to --resume", {
  requires = { "git" },
  proves = "the journal says a render was local the moment the next row lands, so a kill after it can't launder its passes through a resume (H m/81663)",
}, function(t)
  local proj, env = world(t, ", ['local'] = true")
  tracked(proj)
  -- A second file, run after the render, kills its own prova once the render's row is on disk: the
  -- journal then has rows and no end line, as a laptop's crash would leave it.
  fs.write(proj .. "/proofs/zz_kill_test.lua", [[
prova.test("dies mid-run", function(t)
  local deadline = os.time() + 20
  repeat
    local j = shell.run({ "sh", "-c", "cat .prova/var/journals/* 2>/dev/null" })
    if j.stdout:find("renders the probe", 1, true) then break end
  until os.time() > deadline
  shell.run({ "sh", "-c", "kill -9 $PPID" })
end)
]])
  shell.run({ "git", "add", "-A" }, { cwd = proj, check = true })
  env = env .. "PROVA_VAR_DIR= "
  local killed = run(proj, env, "-j 1")
  t:expect(killed.code, killed.stdout):never():equals(0)
  local r = run(proj, env, "--resume")
  t:expect(r.stdout):never():contains("carried forward from")
  t:expect(r.stdout, "the refusal names the local render"):contains("rendered local checkouts (" .. SOURCE .. ")")
end)
