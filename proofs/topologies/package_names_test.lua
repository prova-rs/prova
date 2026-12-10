--- A hyphenated package name is a package name (prova-rs/prova-aws-emulator#1): `prova init package`
--- scaffolds one, `require("my-kit")` loads it and `package lint` passes it, so `[topologies]` and
--- `[capabilities]` take it too. The package is spliced into `require("…")` as a string, so the
--- check still keeps out anything that could break that string; the factory stays an identifier path.

local function run(dir, args)
  return shell.run(prova.bin .. " " .. args, { cwd = dir, merge_stderr = true, timeout = "120s" })
end

--- A consumer of the hyphenated package `my-kit`: a resourceless topology, a capability, and one
--- proof gated on that capability, in its own directory `name` under the test's tempdir (one test's
--- tempdir is one directory, so each case of a loop needs its own).
local function consumer(t, name, topologies, capabilities)
  local root = t:tempdir() .. "/" .. name
  fs.mkdir(root .. "/proofs")
  fs.mkdir(root .. "/plugins")
  fs.write(root .. "/prova.toml", string.format([[
[run]
proofs = ["proofs"]

[dependencies]
my-kit = "plugins/my-kit.lua"

[topologies]
%s

[capabilities]
%s
]], topologies, capabilities))
  fs.write(root .. "/plugins/my-kit.lua", [[
local M = { capabilities = {} }
function M.orders(ctx) return { svc = { url = "http://127.0.0.1:19998" } } end
function M.capabilities.kit_ready() return true end
return M
]])
  fs.write(root .. "/proofs/a_test.lua",
    'prova.test("gated on the kit", { requires = { "kit_ready" } }, function(t) t:expect(1):equals(1) end)\n')
  return root
end

prova.test("a hyphenated package registers as a topology and as a capability", {
  proves = "a package named the way `prova init package` accepts can be registered, not only required",
}, function(t)
  local root = consumer(t, "kit",
    'orders = { package = "my-kit", factory = "orders" }',
    'kit_ready = { package = "my-kit", capability = "kit_ready" }')

  local suite = run(root, "")
  t:expect(suite.code, suite.stdout):equals(0)
  t:expect(suite.stdout, "the capability resolved, so the gated proof ran"):contains("1 passed")

  local up = run(root, "start orders")
  t:defer(function() run(root, "down orders") end)
  t:expect(up.code, up.stdout):equals(0)
  t:expect(up.stdout, "the topology stood up"):contains("http://127.0.0.1:19998")
end)

prova.test("a package or factory that could break the generated require is still refused, by entry", {
  proves = "widening the package name to hyphens admits nothing that escapes the require string",
}, function(t)
  for i, case in ipairs({
    -- Valid Lua if spliced: `(require("my-kit") and os.exit(3) or require("my-kit")).orders`.
    { 'orders = { package = "my-kit\\") and os.exit(3) or require(\\"my-kit", factory = "orders" }', "kit_ready = { intrinsic = \"unix\" }", "[topologies]" },
    { 'orders = { package = "my-kit", factory = "orders-x" }', "kit_ready = { intrinsic = \"unix\" }", "[topologies]" },
    { 'orders = { package = "my-kit", factory = "orders" }', 'kit_ready = { package = "my kit", capability = "kit_ready" }', "[capabilities]" },
  }) do
    local root = consumer(t, "case-" .. i, case[1], case[2])
    local r = case[3] == "[topologies]" and run(root, "start orders") or run(root, "")
    t:defer(function() run(root, "down orders") end)
    t:expect(r.code, r.stdout):never():equals(0)
    t:expect(r.code, "refused, not run: " .. r.stdout):never():equals(3)
    t:expect(r.stdout, "names the section"):contains(case[3])
  end
end)
