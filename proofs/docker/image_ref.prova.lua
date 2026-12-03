--- prova.containerized's image reference: a tag given with an image is applied, a digest-pinned
--- reference is used exactly as written, and a tag that can't apply is refused by name, never dropped.
--- Hermetic: docker.run is stood in for inside the subject's own eval, so no daemon is asked, and the
--- reference the recipe would have run is what comes back.

local function ran(recipe, opts)
  local code = [[
    docker.run = function(o) error("RAN " .. o.image, 0) end
    local r = prova.containerized{ name = "probe", url = function(hp) return "x:" .. hp end, port = 1, ]] .. recipe .. [[ }
    local ok, err = pcall(r.container, { manage = function(_, x) return x end }, ]] .. opts .. [[)
    io.write(tostring(err))
  ]]
  return shell.run({ prova.bin, "eval", code }, { merge_stderr = true, timeout = "30s" }).stdout
end

prova.test_each("an image reference: {why}", {
  { why = "a recipe's tag applies to its image", recipe = 'image = "redis", tag = "7-alpine"', opts = "{}",
    says = "RAN redis:7-alpine" },
  { why = "a caller's tag applies to the caller's image (Two: it ran redis:latest)", recipe = 'image = "redis"',
    opts = '{ image = "redis", tag = "6-alpine" }', says = "RAN redis:6-alpine" },
  { why = "a caller's tag overrides the recipe's", recipe = 'image = "redis", tag = "7-alpine"',
    opts = '{ tag = "6-alpine" }', says = "RAN redis:6-alpine" },
  { why = "a digest-pinned recipe image is run as written", recipe = 'image = "rustfs/rustfs:1.0@sha256:ab12"',
    opts = "{}", says = "RAN rustfs/rustfs:1.0@sha256:ab12" },
  { why = "a digest-pinned caller image is run as written", recipe = 'image = "rustfs/rustfs"',
    opts = '{ image = "rustfs/rustfs@sha256:ab12" }', says = "RAN rustfs/rustfs@sha256:ab12" },
  { why = "a registry port is no tag", recipe = 'image = "localhost:5000/redis", tag = "7"', opts = "{}",
    says = "RAN localhost:5000/redis:7" },
  { why = "a tag the reference already names is the same reference", recipe = 'image = "redis"',
    opts = '{ image = "redis:7", tag = "7" }', says = "RAN redis:7" },
  { why = "a tag beside a digest is refused by name", recipe = 'image = "rustfs/rustfs@sha256:ab12", tag = "1.0"',
    opts = "{}", says = "probe: image rustfs/rustfs@sha256:ab12 is pinned by digest, so tag 1.0 beside it can't apply" },
  { why = "a second tag is refused by name", recipe = 'image = "redis"', opts = '{ image = "redis:7", tag = "6" }',
    says = "probe: image redis:7 already names tag 7, and tag 6 is given beside it: name one" },
}, function(t, c)
  local said = ran(c.recipe, c.opts)
  t:expect(said):contains(c.says)
end)
