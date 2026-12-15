-- Quality gate: prova reads time through one clock (docs/design/clock.md). A direct read of the system's
-- time (`Instant::now(`, `SystemTime::now(`) outside crates/prova-clock is a bound a test can only wait
-- out, never move. The count is ratcheted per crate and in all, falling to zero: a head that moves a read
-- onto a handed-in Clock lowers it, and a new direct read is red. Tests count too: a test that waits on
-- the system's time is the slow test this gate exists to end.

local DIRECT = { "Instant::now(", "SystemTime::now(" }
local HOME = "crates/prova-clock/"

local function rust_files(root)
  local seen, out = {}, {}
  for _, pat in ipairs({ "*.rs", "**/*.rs" }) do
    for _, p in ipairs(fs.glob(root, pat)) do
      if not seen[p] then
        seen[p] = true
        out[#out + 1] = p
      end
    end
  end
  table.sort(out)
  return out
end

-- Line comments are blanked so a doc line naming a call is none; strings are kept (a read is never in one).
local function reads(text)
  local n = 0
  for line in (text .. "\n"):gmatch("([^\n]*)\n") do
    local code = line:gsub("//.*$", "")
    for _, call in ipairs(DIRECT) do
      local from = 1
      while true do
        local at = code:find(call, from, true)
        if not at then
          break
        end
        n = n + 1
        from = at + #call
      end
    end
  end
  return n
end

prova.test("direct reads of the system's time fall to zero outside prova-clock", {
  switch = "quality",
  covers = "docs/design/clock.md#one-clock",
}, function(t)
  local prefix = prova.root .. "/"
  local per, total, files = {}, 0, 0
  for _, p in ipairs(rust_files(prova.root .. "/crates")) do
    local rel = p:sub(#prefix + 1)
    files = files + 1
    if rel:sub(1, #HOME) ~= HOME and not rel:find("/target/", 1, true) then
      local n = reads(fs.read(p))
      if n > 0 then
        local crate = rel:match("^crates/([^/]+)/") or rel
        per[crate] = (per[crate] or 0) + n
        total = total + n
      end
    end
  end
  -- Vacuity guard: a glob that found nothing would count zero and pass.
  t:expect(files, "suspiciously few Rust files scanned"):gt(50)
  local names = {}
  for crate in pairs(per) do
    names[#names + 1] = crate
  end
  table.sort(names)
  print(("clock: %d direct reads of the system's time outside prova-clock"):format(total))
  for _, crate in ipairs(names) do
    print(("  %5d  %s"):format(per[crate], crate))
    measure.ratchet(t, "rust.clock.direct." .. crate, per[crate], { set = "quality", direction = "lower_is_better" })
  end
  measure.ratchet(t, "rust.clock.direct", total, { set = "quality", direction = "lower_is_better" })
end)
