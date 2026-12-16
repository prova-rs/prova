--- An agent without prova's MCP server (a chat assistant, a review bot, a repo with no prova yet)
--- reads prova's surface from a published llms.txt (docs/design/agent-ergonomics.md#llms-txt-is-the-shipped-surface).
--- Both files are rendered by the binary from what it embeds, so this proof asks `prova.bin`.

local COVERS = "docs/design/agent-ergonomics.md#llms-txt-is-the-shipped-surface"

--- `prova <args>` from a fresh, empty directory with its own HOME, config and cache: no project, no
--- user registries, nothing of this machine's. Two calls differ in all four, so a page that read any of
--- them would differ too.
local function from_nowhere(t, args)
  local dir = t:tempdir()
  local argv = { prova.bin }
  for _, a in ipairs(args) do argv[#argv + 1] = a end
  local r = shell.run(argv, {
    cwd = dir, timeout = "60s",
    env = { HOME = dir, XDG_CONFIG_HOME = dir .. "/.config", XDG_CACHE_HOME = dir .. "/.cache", NO_COLOR = "1" },
  })
  t:expect(r.code, "prova " .. table.concat(args, " ") .. ":\n" .. r.stderr):equals(0)
  return r.stdout, dir
end

local function topics(t)
  local listing = from_nowhere(t, { "learn" })
  local keys = {}
  for line in listing:gmatch("[^\n]+") do
    local key = line:match("^  ([a-z][a-z%-]*)%s%s+%S")
    if key and key ~= "skill" then keys[#keys + 1] = key end
  end
  t:expect(#keys > 20, "the catalog lists its topics:\n" .. listing):is_true()
  return keys
end

prova.test("learn --llms-full holds the skill, every topic and every stub, the same from anywhere", {
  covers = COVERS,
}, function(t)
  local full, here = from_nowhere(t, { "learn", "--llms-full" })
  local again, there = from_nowhere(t, { "learn", "--llms-full" })
  t:expect(again, "the same from another directory"):equals(full)
  t:expect(full, "names no directory it ran in"):never():contains(here)
  t:expect(full, "names no directory it ran in"):never():contains(there)
  -- Inside a project it says the same: the file is prova's surface, not this project's view of it.
  local inside = shell.run({ prova.bin, "learn", "--llms-full" }, {
    cwd = prova.root, timeout = "60s",
    env = { XDG_CONFIG_HOME = here .. "/.config", XDG_CACHE_HOME = here .. "/.cache", NO_COLOR = "1" },
  })
  t:expect(inside.stdout, "the same inside a project"):equals(full)

  local skill = from_nowhere(t, { "learn", "skill" })
  t:expect(full, "the skill, whole"):contains(skill:gsub("%s+$", ""))
  for _, key in ipairs(topics(t)) do
    local page = from_nowhere(t, { "learn", key })
    t:expect(full, "`learn " .. key .. "`, whole"):contains(page:gsub("%s+$", ""))
  end
  -- The stubs introspect reads: a class, a field and a function, as the stub file spells them.
  for _, line in ipairs({ "---@class prova.ShellOpts", "---@field stdin", "function shell.run(" }) do
    t:expect(full, "the stubs: " .. line):contains(line)
  end
end)

prova.test("learn --llms is an llms.txt: what prova is, its topics, and the full file for this version", {
  covers = COVERS,
}, function(t)
  local index = from_nowhere(t, { "learn", "--llms" })
  t:expect(index:match("^# Prova\n"), "an llms.txt opens with its name:\n" .. index):is_truthy()
  t:expect(index:match("\n> [^\n]+"), "then a one-line summary"):is_truthy()
  local version = shell.run({ prova.bin, "--version" }).stdout:match("prova (%S+)")
  t:expect(index, "names its version"):contains(version)
  t:expect(index, "links the full file"):contains("https://github.com/prova-rs/prova/releases/")
  t:expect(index, "…by its name"):contains("/llms-full.txt")
  for _, key in ipairs(topics(t)) do
    t:expect(index, "lists `" .. key .. "`"):contains("`" .. key .. "`")
  end
end)

prova.test("each release attaches both files, made by the binary it ships", {
  covers = COVERS,
}, function(t)
  local workflow = fs.read(prova.root .. "/.github/workflows/release.yml")
  t:expect(workflow, "the release build renders the full file"):contains("learn --llms-full > llms-full.txt")
  t:expect(workflow, "…and the index"):contains("learn --llms > llms.txt")
  t:expect(workflow, "…and uploads them, replacing a rerun's"):contains("llms.txt llms-full.txt --clobber")
end)
