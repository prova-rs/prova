--- Local mode, archetect's `-l` in a proof: a git source whose repository name matches a directory
--- under the author's `locals.paths` renders from that checkout, never fetched. Asked per render
--- (`local = true`) or for the whole run (`prova --local`, which sets ARCHETECT_LOCAL as `-l` does),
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

prova.test("prova --local turns local mode on for every render in the run", function(t)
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
