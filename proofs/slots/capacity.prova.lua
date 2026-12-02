--- The house's capacity slots, black-box (ergon:E/prova-joins-capacity-slots): with no slots directory named, a
--- heavy prova joins the house's (`ANEMNEZ_CAPACITY_DIR`), so an agent's own run is counted beside Herald's gates and
--- Horai's sweeps. Its wait is bounded and says who holds the slots; its children never take a second one. Every row
--- names its own directory and clears `PROVA_MACHINE_SLOT_HELD` (the conducting run marks it), so none reaches the
--- host's slots.

local sandbox = prova.fixture("capacity-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  fs.mkdir(root .. "/slots")
  fs.mkdir(root .. "/bin")
  fs.mkdir(root .. "/pkg")
  fs.write(root .. "/slots/slots", "1\n")
  fs.write(root .. "/pkg/prova.toml", '[run]\nproofs = ["proofs"]\n')
  -- A stand-in cargo: says whether it was told its slot is held, and who holds the slot.
  fs.write(root .. "/bin/cargo", "#!/bin/sh\necho \"held=$PROVA_MACHINE_SLOT_HELD\"\ncat \"$ANEMNEZ_CAPACITY_DIR/slot-0.lock\" 2>/dev/null\ntrue\n")
  shell.run({ "chmod", "+x", root .. "/bin/cargo" })
  return { root = root, slots = root .. "/slots", cargo = root .. "/bin/cargo" }
end)

local function env(sb, more)
  local e = {
    ANEMNEZ_CAPACITY_DIR = sb.slots,
    PROVA_MACHINE_SLOT_HELD = "",
    PROVA_MACHINE_SLOTS = "",
    PROVA_VAR_DIR = "",
  }
  for k, v in pairs(more or {}) do
    e[k] = v
  end
  return e
end

prova.test("a heavy prova joins the house's slots and tells its children theirs is held", {
  proves = "an agent's prova lock -- cargo <heavy> holds one of the house's slots while cargo runs, and cargo is told so",
}, function(t)
  local sb = t:use(sandbox)
  local r = shell.run({ prova.bin, "lock", "cargo", "--", sb.cargo, "build" }, { cwd = sb.root .. "/pkg", env = env(sb) })
  t:expect(r.code, r.stderr):equals(0)
  t:expect(r.stdout, "the child is told its slot is held"):contains("held=1")
  t:expect(r.stdout, "the slot names this prova while cargo runs"):contains("prova lock cargo -- " .. sb.cargo .. " build")
end)

prova.test("a run waits for a held slot at most its bound, naming who holds it, then runs without one", {
  proves = "rule 4: the wait is bounded and said with its holders; a holder that never lets go costs the bound, never a hang",
}, function(t)
  local sb = t:use(sandbox)
  -- The slot is held by another taker for longer than the row's bound (perl's flock: the protocol's own lock).
  local holder = shell.spawn({
    "perl", "-e",
    'use Fcntl ":flock"; open F, ">", $ARGV[0] or die; flock(F, LOCK_EX) or die; '
      .. 'syswrite F, "herald gate train/x pid=$$\\n"; print "held\\n"; $| = 1; sleep 30',
    sb.slots .. "/slot-0.lock",
  })
  t:defer(function() holder:stop() end)
  prova.retry(function()
    return fs.exists(sb.slots .. "/slot-0.lock") and fs.read(sb.slots .. "/slot-0.lock"):find("herald gate", 1, true)
  end, { timeout = "10s", message = "the holder never took the slot" })
  local r = shell.run({ prova.bin, "lock", "cargo", "--", sb.cargo, "build" },
    { cwd = sb.root .. "/pkg", env = env(sb, { PROVA_MACHINE_SLOT_WAIT = "1s" }) })
  t:expect(r.code, r.stderr):equals(0)
  t:expect(r.stderr, "the wait is said with its bound and holder"):contains("waiting for one, at most 1s (held by: herald gate train/x")
  t:expect(r.stderr, "past the bound it runs without one, said"):contains("came free within 1s; running without one")
  t:expect(r.stdout, "and still tells its children not to take one"):contains("held=1")
end)

prova.test("a prova whose caller holds its slot takes none", {}, function(t)
  local sb = t:use(sandbox)
  local r = shell.run({ prova.bin, "lock", "cargo", "--", sb.cargo, "build" },
    { cwd = sb.root .. "/pkg", env = env(sb, { PROVA_MACHINE_SLOT_HELD = "1" }) })
  t:expect(r.code, r.stderr):equals(0)
  t:expect(r.stdout:find("prova lock", 1, true), "no slot taken, so its file names no prova: " .. r.stdout):is_nil()
end)
