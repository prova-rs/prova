--- Coverage, layered (docs/design/verifiers.md#coverage-of-the-whole-bar): ONE conduct, three
--- numbers. The unit layer (`cargo llvm-cov nextest`) and the black-box layer (the proof suite
--- through an instrumented prova, every `prova.bin` child writing its own profraw) are staged,
--- so each layer reports alone AND merged — the DELTA is the signal: a file rich in black-box
--- coverage but naked at the unit layer is proven behavior with no fast local feedback, the
--- exact place granular unit tests still earn their keep.
---
--- Layout is cargo-llvm-cov's OWN (no CARGO_TARGET_DIR override): builds isolate into
--- target/llvm-cov-target (never thrashing target/debug), profraws land at the MAIN target root
--- (show-env's LLVM_PROFILE_FILE), the cached profdata lives at target/llvm-cov-target/*.profdata.
--- Hand-rolling an extra isolation dir double-nested that layout and pointed the suite's
--- profraws where `report` never looks — three conducts read unit == blackbox == merged to
--- fourteen digits before this comment existed.

-- Where `report` actually reads profraws: the llvm-cov target dir's ROOT (nextest writes there).
-- show-env's LLVM_PROFILE_FILE points at the MAIN target root, which report never reads — a
-- census after a "identical three ways" conduct found 768 visible nextest profraws nested and
-- 444 invisible suite profraws at the main root. The suite's profile path is therefore pinned
-- into the scan root, and the staging dir lives OUTSIDE it so staged files are truly unseen.
-- WHERE THE FLOORS SIT, and why they are not the high-water mark (re-banked 2026-08-16).
--
-- A ratchet banked at a peak fails forever after. The 2026-08-11 floors were set as the closing
-- act of a push whose whole purpose was raising them — the most favourable measurement the tree
-- had ever produced — and CI went red within a day, stayed red for five, and cost two sessions
-- arguing about a number instead of reading it.
--
-- So each coverage floor now carries a BAND, and the trigger sits a few degrees back from the
-- edge. The band is not slack to be spent; it is the distance at which a trip still has obvious
-- material behind it. Trip a ratchet 1pp down and the unit-owed worklist below names files with
-- 40+ point deltas — real work, chosen by consequence. Trip it at 0.01pp and the only moves left
-- are the ones that damage the codebase: tests that execute lines without asserting behavior,
-- written to move a number rather than to catch a defect.
--
-- The bands are sized from measured behavior, not taste:
--
--   unit      1.0  Was ZERO, and that is what proved the point: two runs of IDENTICAL code
--                  measured 21043 and 21040 covered lines, and the 0.0019pp difference failed the
--                  release gate. The metric has run-to-run jitter, so a zero-tolerance floor gates
--                  releases on noise. 1.0pp is also roughly a week of this tree's feature velocity
--                  (four days of features diluted it ~0.76pp), so ordinary work does not trip it.
--   blackbox  1.0  Unchanged — it was already the one band sized for a layer whose denominator
--                  moves when instrumented objects enter or leave the scan.
--   merged    0.5  Half the others on purpose: the union of both layers moves LESS, because a
--                  proof-first tree covers new behavior black-box as it lands.
--
-- Raising a floor is `--update-baseline` (it tightens only, and refuses to loosen). LOWERING one
-- is a hand edit of .prova/baselines/quality.json, deliberately — with the reason in the commit,
-- never as a way past a red gate.
-- Cargo's target directory, where `cargo llvm-cov report` and `cargo llvm-cov nextest` look and
-- where an ordinary build lands the trampoline: `$CARGO_TARGET_DIR` when set (relative to the
-- root), else `<root>/target`. Hard-coding `<root>/target` split one conduct across two places
-- wherever CARGO_TARGET_DIR points elsewhere (a Horai home's warm dir): the suite's profraws were
-- staged under the root while the unit layer and every report read the other, so the merge never
-- saw the suite and read exactly the unit layer (75.35% against an 80.4 floor, for unchanged code),
-- and the trampoline check read a stale binary nothing builds.
local TARGET = (function()
  local dir = os.getenv("CARGO_TARGET_DIR")
  if dir == nil or dir == "" then return prova.root .. "/target" end
  if dir:sub(1, 1) ~= "/" then return prova.root .. "/" .. dir end
  return dir
end)()
local COV_DIR = TARGET .. "/llvm-cov-target"
local SUITE_STAGE = TARGET .. "/suite-profraws"
local EXEC_STAGE = TARGET .. "/exec-stage"
local PROBE_DIR = TARGET .. "/instrument-probe"

--- `cargo llvm-cov show-env` as a table (values are single-quoted).
local function cov_env()
  local r = shell.run({ "cargo", "llvm-cov", "show-env" }, { cwd = prova.root })
  local env = {}
  for line in (r.stdout or ""):gmatch("[^\n]+") do
    local k, v = line:match("^([%w_]+)='?([^']*)'?$")
    if k then env[k] = v end
  end
  -- SEPARATE THE FINGERPRINT, so the instrumented build is actually COMPILED.
  --
  -- cargo keeps compilation artifacts in a shared build directory outside `--target-dir`
  -- (`~/.cache/cargo/build/<hash>`, 529G of it here), and `--target-dir` only decides where finished
  -- artifacts are placed. show-env instruments through `RUSTC_WRAPPER` + a crate-name allowlist —
  -- and **the wrapper is not part of cargo's fingerprint**. So an instrumented build and an ordinary
  -- one hash identically, alias each other in that cache, and whichever compiled last is what both
  -- get. One bug, two symptoms, both measured here:
  --
  --   * the coverage subject came out UNINSTRUMENTED (the cache held ordinary artifacts) — a fresh
  --     `--target-dir` compiled *nothing at all*, which is the tell;
  --   * `target/debug/prova` came out INSTRUMENTED (the cache held coverage artifacts), so every
  --     ordinary prova run littered — 404 `default_*.profraw` reached the repo root.
  --
  -- `--cfg=coverage` is a RUSTFLAG, and rustflags ARE fingerprinted, so adding it gives the coverage
  -- build its own cache identity and forces a real compile. The wrapper then does the instrumenting
  -- it already does correctly (verified: it instruments fine whenever compilation actually happens),
  -- which keeps instrumentation SELECTIVE — workspace crates only, per the allowlist. That
  -- selectivity is the reason not to just set `-Cinstrument-coverage` globally here: that would
  -- instrument every third-party dependency too and drag them into the denominator every layer is
  -- measured against.
  --
  -- `--cfg=coverage` is llvm-cov's own flag (it ships in the wrapper's rustflags, and llvm-cov sets
  -- it by default — `--no-cfg-coverage` opts out), not an invention. `\31` is the encoded-rustflags
  -- separator.
  --
  -- It is chosen partly BECAUSE this tree has no `#[cfg(coverage)]` anywhere (checked: zero uses), so
  -- it moves the fingerprint without changing a single line of what compiles — coverage measures the
  -- code that ships. That is the invariant to preserve: the day someone adds a `#[cfg(coverage)]`
  -- arm, this flag stops being inert and the lane starts measuring something the release never runs.
  env.CARGO_ENCODED_RUSTFLAGS = "--cfg\31coverage"
  return env
end

--- Does `bin` actually write a profile when asked to? The harness's own instrument, verified before
--- anything is measured with it.
---
--- This exists because the alternative is a mystery. When the wrapper silently stopped
--- instrumenting, every layer still produced a number: the black-box percent collapsed, the ratchet
--- went red, and the failure looked exactly like lost coverage. A measuring apparatus that cannot
--- confirm it is measuring is the vacuous green wearing a lab coat — so the conduct proves the
--- instrument first, and says so in the mechanism's own vocabulary when it fails.
---
--- `--version` is the probe verb: it answers as the binary you invoked (no trampoline, no manifest
--- resolution), so what emits the profile is exactly the subject and not something it re-exec'd.
local function emits_profile(bin)
  fs.remove_all(PROBE_DIR)
  fs.mkdir(PROBE_DIR)
  shell.run({ bin, "--version" },
    { cwd = PROBE_DIR, merge_stderr = true,
      env = { LLVM_PROFILE_FILE = PROBE_DIR .. "/probe-%p.profraw" } })
  local n = #fs.glob(PROBE_DIR, "*.profraw")
  fs.remove_all(PROBE_DIR)
  return n > 0
end

local function purge(dir, pat)
  for _, f in ipairs(fs.glob(dir, pat)) do
    fs.remove_all(f)
  end
end

--- What coverage is measured ABOUT: shipped code. `xtask` is this repo's build automation — it
--- runs on a developer's machine to produce artifacts, it is never in a release, and no user can
--- reach it. Measuring it puts 88 lines a test suite has no business exercising into the
--- denominator of every layer, which is not a coverage gap but a category error.
---
--- Scoped deliberately and on its own merits, not as a route past a red ratchet: it is worth
--- ~+0.23pp, the gap it was decided against was ~217 lines, and the floors are re-banked against
--- the new denominator in the same commit so nothing is credited twice.
local IGNORE_FILES = "(^|/)xtask/"

--- Report over the profraws currently at the scan root. The cached profdata is purged first:
--- `report` reuses it and would silently ignore every profraw written since the last merge.
local function fresh_report()
  purge(COV_DIR, "*.profdata")
  local r = shell.run(
    { "cargo", "llvm-cov", "report", "--json", "--ignore-filename-regex", IGNORE_FILES },
    { cwd = prova.root, timeout = "600s" }
  )
  return json.decode(r.stdout or "{}")
end

--- The LLVM tools rustc ships (`llvm-tools-preview`), which `cargo llvm-cov` itself drives.
local function llvm_tool(name)
  local sysroot = shell.run({ "rustc", "--print", "sysroot" }, { timeout = "10s" }).stdout:gsub("%s+$", "")
  local host = shell.run({ "rustc", "-vV" }, { timeout = "10s" }).stdout:match("host: (%S+)")
  return sysroot .. "/lib/rustlib/" .. host .. "/bin/" .. name
end

--- What `cargo llvm-cov` leaves out of every report by default, plus this lane's own (IGNORE_FILES):
--- a report on one object must exclude exactly what the directory reports exclude, or the layers
--- stop being comparable.
local SHIPPING_IGNORE = "(^|/)(rustc/[0-9a-f]+|\\.cargo/(registry|git)|\\.rustup/toolchains|tests|examples|benches|xtask)/"

--- The black-box layer, reported against the SHIPPING binary alone (`debug/prova`, the one binary
--- this workspace ships) over the profraws at the scan root. `cargo llvm-cov report` counts every
--- instrumented object in the scan, and an earlier conduct's nextest leaves test-cfg `.rlib`s there
--- that staging can't tell apart, so the directory report read two populations: ~34k lines cold
--- (after a wipe) and ~42k warm, for identical code (ergon:E/coverage-first-conduct-short). One
--- named object is one population, cold or warm.
local function shipping_report()
  local profraws = fs.glob(COV_DIR, "*.profraw")
  local profdata = COV_DIR .. "/blackbox-shipping.profdata"
  local merge = { llvm_tool("llvm-profdata"), "merge", "-sparse", "-o", profdata }
  for _, f in ipairs(profraws) do merge[#merge + 1] = f end
  local m = shell.run(merge, { cwd = prova.root, timeout = "600s", merge_stderr = true })
  if m.code ~= 0 then return { error = "llvm-profdata merge failed: " .. (m.stdout or "") } end
  local r = shell.run({ llvm_tool("llvm-cov"), "export", "-format=text", "-summary-only",
      "-instr-profile=" .. profdata, "-ignore-filename-regex=" .. SHIPPING_IGNORE,
      COV_DIR .. "/debug/prova" },
    { cwd = prova.root, timeout = "600s" })
  fs.remove_all(profdata)
  if r.code ~= 0 then
    -- A missing debug/prova or absent llvm-tools leaves stdout empty: said here, never decoded.
    return { error = "llvm-cov export failed: " .. (r.stderr or "") }
  end
  return json.decode(r.stdout)
end

local function pct(rep)
  return rep.data[1].totals.lines.percent
end

--- Move the linked executables out of `deps/` (or back). `report` derives its denominator from
--- every instrumented object it can scan, so the previous conduct's TEST binaries must be out of
--- sight while the black-box layer reports (measured live: their `#[cfg(test)]` code cost that
--- layer 8.2 points — 68.9% read as 60.7%). Extensionless files in deps are the linked
--- executables; the .rlib/.d fingerprint artifacts that drive incremental compiles stay put, so
--- the round trip costs one prova relink and nothing else. Moving back never clobbers: a fresh
--- artifact under a staged name (the just-relinked prova bin) wins and the stale copy is dropped.
local function stage_execs(back)
  fs.mkdir(EXEC_STAGE)
  local deps = COV_DIR .. "/debug/deps"
  local from = back and EXEC_STAGE or deps
  local to = back and deps or EXEC_STAGE
  for _, f in ipairs(fs.glob(from, "*")) do
    if not f:match("%.%w+$") then
      local dest = to .. "/" .. f:match("([^/]+)$")
      if fs.exists(dest) then
        fs.remove_all(f)
      else
        shell.run({ "mv", f, dest }, { cwd = prova.root })
      end
    end
  end
end

--- The linked executables still sitting in `deps/` — what the black-box report would scan.
---
--- `stage()` has always returned its moved count and its caller has always checked it ("a silent
--- no-op staging is how three identical layers passed for a merge"). `stage_execs` never got that
--- twin, and the asymmetry is the whole bug: it silently moves nothing when `deps/` is absent or
--- already bare, and nothing downstream notices.
---
--- The check belongs on the resulting STATE rather than on the action, because moving nothing is
--- CORRECT on the first conduct after a wipe (nextest has not built yet) and WRONG on every
--- conduct after one. Only the state tells those apart.
---
--- Why it matters, measured 2026-08-19/20: the black-box layer has two basis regimes — ~25,300
--- lines when `deps/` is bare and ~31,300 when the test executables are still in it, which reads
--- as 73.6% and 56.8% for identical code.
---
--- **Corrected 2026-08-24: the floors were banked in the ~31,300 regime, not the bare one.** Measured
--- back to back with an identical numerator (19,665): a first conduct after a wipe read 74.31%, the
--- next read 62.83% — and the banked floor is 62.4. So the steady state is what the floor holds, and
--- this staging is not what selects the regime: it removes the linked EXECUTABLES, while the
--- test-cfg `.rlib`s that carry `#[cfg(test)]` lines into the denominator stay in the scan. Keep the
--- check — an executable in the scan is still a real skew — but do not read it as producing the bare
--- basis. Only a wiped generation does that, and it flatters the number by ~11 points.
local function staged_execs_remaining()
  local left = {}
  for _, f in ipairs(fs.glob(COV_DIR .. "/debug/deps", "*")) do
    if not f:match("%.%w+$") then
      left[#left + 1] = f:match("([^/]+)$")
    end
  end
  return left
end

--- Move every profraw at the scan root into the stage (or back out of it). Loud when a stage
--- that must move files moves none — a silent no-op staging is how three identical "layers"
--- passed for a merge, live.
local function stage(back)
  fs.mkdir(SUITE_STAGE)
  local from = back and SUITE_STAGE or COV_DIR
  local to = back and COV_DIR or SUITE_STAGE
  local moved = 0
  for _, f in ipairs(fs.glob(from, "*.profraw")) do
    shell.run({ "mv", f, to .. "/" }, { cwd = prova.root })
    moved = moved + 1
  end
  return moved
end

--- Where cargo keeps the instrumented objects: `<build-dir>/llvm-cov-target` when a build dir is
--- configured apart from the target dir (a Horai home's CARGO_BUILD_BUILD_DIR), else COV_DIR itself.
--- `cargo llvm-cov report` scans both, so a wipe must clear both. Clearing only COV_DIR left
--- 0.30.25's objects beside 0.30.26's: unit and merged read 44004 lines against 42331, with the
--- extra ~1,500 uncovered, while the shipping-only layer grew by 108.
local function cov_build_dir(env)
  local build = env.CARGO_LLVM_COV_BUILD_DIR
  if build == nil or build == "" then return COV_DIR end
  return build .. "/llvm-cov-target"
end

--- What names a generation of instrumented objects: this tree's Cargo.lock (its own versions and
--- every dependency's) and the compiler, since either one changes the hash in an object's file name,
--- so the old file stays beside the new. Never `prova.version`, which is the CONDUCTING binary's: a
--- version bump conducted by the same prova would keep the old generation.
local function generation()
  local rustc = shell.run({ "rustc", "-vV" }, { cwd = prova.root, check = true, timeout = "10s" }).stdout
  return rustc .. fs.read(prova.root .. "/Cargo.lock")
end

--- The instrumented objects in the scan that this generation didn't build, read by value: a linked
--- object no newer than the stamp, which is written before the generation's first build.
local function stale_objects(cov_build, stamp)
  local stale = {}
  local dirs = cov_build == COV_DIR and { COV_DIR } or { COV_DIR, cov_build }
  for _, dir in ipairs(dirs) do
    local deps = dir .. "/debug/deps"
    if fs.exists(deps) then
      local r = shell.run({ "find", deps, "-type", "f", "(", "-name", "*.rlib", "-o", "!", "-name", "*.*", ")",
        "!", "-newer", stamp }, { check = true, timeout = "60s" })
      for f in r.stdout:gmatch("[^\n]+") do stale[#stale + 1] = f:match("([^/]+)$") end
    end
  end
  return stale
end

-- Conduct once: data-clean, instrumented build, the black-box layer (reported alone, against
-- the shipping binary only), the unit layer (reported alone), the merge. DATA-only clean — the
-- instrumented build artifacts are the expensive stage and stay for incremental conducts. The
-- suite must be green to be measured.
local conduct = prova.fixture("layered-coverage", Scope.File, function()
  local env = cov_env()
  -- A stale-generation guard: instrumented objects from a previous generation inflate the report's
  -- denominator (measured live: the 0.19.0 bump left 0.18.0 objects behind and both layers
  -- "regressed" by the same ~27% — a denominator artifact, not lost coverage). A mismatch wipes
  -- every directory the report scans before anything builds.
  local cov_build = cov_build_dir(env)
  local stamp = COV_DIR .. "/.prova-version-stamp"
  local now = generation()
  if not fs.exists(stamp) or fs.read(stamp) ~= now then
    fs.remove_all(COV_DIR)
    fs.remove_all(cov_build)
    fs.remove_all(EXEC_STAGE) -- staged executables are the wiped generation's — stale with it
    fs.mkdir(COV_DIR)
    fs.write(stamp, now)
  end
  purge(COV_DIR, "*.profraw")
  purge(COV_DIR, "*.profdata")
  purge(TARGET, "*.profraw") -- strays from the misdirected show-env path
  purge(prova.root, "default_*.profraw") -- pre-run root strays (see the sweep below) are stale
  fs.remove_all(SUITE_STAGE)
  stage_execs(true) -- an aborted conduct leaves executables staged; restore before building

  -- `--target-dir` is EXPLICIT because newer cargo-llvm-cov stopped setting CARGO_TARGET_DIR in
  -- show-env (it instruments via RUSTC_WRAPPER instead): without it this build lands the
  -- instrumented binary in target/debug — the TRAMPOLINE's binary — and every later `prova`
  -- invocation is silently instrumented, dropping a default_*.profraw into its cwd at exit
  -- (36 of them once reached the repo root and the snapshot). Isolation is the contract the
  -- header describes; this pin is what enforces it now that show-env no longer does.
  local build = shell.run({ "cargo", "build", "-p", "prova-cli", "--target-dir", COV_DIR },
    { cwd = prova.root, env = env, timeout = "1800s", merge_stderr = true })
  if build.code ~= 0 then
    return { error = "instrumented build failed:\n" .. (build.stdout or "") }
  end

  -- The OTHER half of the isolation contract. `--target-dir` above keeps instrumentation out of
  -- target/debug; this checks it stayed out. An instrumented trampoline binary is not a harmless
  -- extra: every nested `prova` the suite spawns then writes a profile into whatever cwd it happens
  -- to hold, which both litters the tree and can drop profraws into the scan root and silently
  -- corrupt the numbers this conduct reports. Measured: 404 `default_*.profraw` at the repo root
  -- accumulated from one contaminated generation before anything noticed.
  local trampoline = TARGET .. "/debug/prova"
  if fs.exists(trampoline) and emits_profile(trampoline) then
    return { error =
      "the ORDINARY build tree is instrumented: " .. trampoline .. " writes a profile.\n" ..
      "  Coverage isolation is broken — every nested prova in the suite will litter profraws and " ..
      "may\n" ..
      "  corrupt this conduct's scan.\n" ..
      "  Cure: `cargo clean -p prova-core -p prova-cli -p prova-archetect -p xtask`, then " ..
      "`rm -f default_*.profraw`.\n" ..
      "  NOT `rm -rf target/debug` alone — cargo keeps compilation artifacts in a shared build dir " ..
      "outside\n" ..
      "  target/, so deleting target/ re-links the SAME contaminated objects straight back. " ..
      "Instrumentation\n" ..
      "  belongs only under " .. COV_DIR .. "." }
  end

  -- Prove the instrument before measuring with it. A subject that emits no profile makes every
  -- number below meaningless while still producing one — which is how this harness once reported a
  -- collapsed black-box percent and sent two sessions after a ratchet instead of a build flag.
  if not emits_profile(COV_DIR .. "/debug/prova") then
    return { error =
      "the coverage subject is NOT instrumented: " .. COV_DIR .. "/debug/prova wrote no profraw " ..
      "when run with LLVM_PROFILE_FILE set.\n" ..
      "  Nothing below would measure anything, so the conduct stops here rather than reporting a " ..
      "number.\n" ..
      "  This is a build-flag failure, never a coverage regression. Check that `cargo llvm-cov " ..
      "show-env`\n" ..
      "  still exports __CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS (this harness forwards it as " ..
      "CARGO_ENCODED_RUSTFLAGS)\n" ..
      "  and that a plain `RUSTFLAGS=-Cinstrument-coverage cargo build` still instruments on this " ..
      "toolchain." }
  end

  -- Layer 1, observed: the black-box suite through the instrumented binary — reported BEFORE
  -- the unit stage builds anything, deliberately. `report` derives its denominator from every
  -- instrumented object in the target dir, so once nextest's test binaries exist, the black-box
  -- layer pays denominator rent for `#[cfg(test)]` code it can never execute — measured live:
  -- each unit-test batch sank the black-box percent (~0.2–1.2%/batch) until the layer breached
  -- its own tolerance band with no behavior change anywhere. Suite-first, the black-box
  -- denominator is the shipping code alone. ONLY what instrumentation needs crosses in (ambient
  -- cargo vars redirected sandbox proofs' builds, live):
  --
  --   LLVM_PROFILE_FILE  the %p pattern rides into every prova.bin child.
  --   PROVA_SUBJECT_BIN  makes those children the INSTRUMENTED build. The recursion is where the
  --                      runtime executes, so it is most of what this layer measures — and until
  --                      2026-08-16 it was measuring none of it. The variable this replaces,
  --                      `PROVA_TRAMPOLINED`, was read by nothing: it named a re-exec mechanism
  --                      that had since been retired, so `prova.bin` resolved to the declared
  --                      [runner] (the ordinary uninstrumented target/debug/prova) and every child
  --                      contributed zero. The layer read 45% against a 69% floor with no coverage
  --                      lost, and the ratchet was blamed for four days.
  local suite = shell.run({ COV_DIR .. "/debug/prova" },
    { cwd = prova.root, timeout = "1200s", merge_stderr = true,
      env = { LLVM_PROFILE_FILE = COV_DIR .. "/suite-%p-%m.profraw",
              PROVA_SUBJECT_BIN = COV_DIR .. "/debug/prova" } })
  if suite.code ~= 0 then
    -- The tail of this capture is NOT the failure. A run's summary is the last thing the runner
    -- prints, but detached children (`--reprovision`, backgrounded with `&`) hold the same pipe
    -- open and keep narrating after the parent exits — so the final bytes are reliably progress
    -- noise, and a `:sub(-2000)` of it showed twelve identical "running … done in 1.7s" lines and
    -- not one word about what failed. Measured: three consecutive conducts were diagnosed blind
    -- because of it. Select the reporter's own verdict lines instead, and keep the whole capture.
    local log = prova.root .. "/target/coverage-suite.log"
    fs.write(log, suite.stdout or "")
    local verdicts = {}
    for line in (suite.stdout or ""):gmatch("[^\n]+") do
      if line:match("FAIL") or line:match("%d+ passed,") then
        verdicts[#verdicts + 1] = line
      end
    end
    if #verdicts == 0 then
      verdicts[1] = "(the suite printed no verdict line at all — it died rather than reported)"
    end
    return { error = "the black-box suite is red under instrumentation — fix the bar before measuring it:\n"
      .. table.concat(verdicts, "\n") .. "\n  full capture: " .. log }
  end
  -- Sweep root strays INTO the scan root before reporting. An instrumented child whose
  -- environment lost LLVM_PROFILE_FILE falls back to `default_<sig>_0_<pid>.profraw` in its
  -- own cwd — LLVM's default, not a path prova controls. Same binary, same signature, so the
  -- data is mergeable: sweeping it in counts that coverage instead of littering the repo root
  -- (36 of these were once snapshotted into history before this sweep existed).
  for _, f in ipairs(fs.glob(prova.root, "default_*.profraw")) do
    shell.run({ "mv", f, COV_DIR .. "/" }, { cwd = prova.root })
  end

  -- Did the RECURSION get measured? This layer's number is mostly what `prova.bin` children
  -- executed, so one profraw per instrumented process is the evidence that the thing being
  -- reported is the thing intended. When the subject silently reverted to the uninstrumented
  -- build, the suite still passed, the report still produced a number, and the only visible
  -- symptom was 24 points of "regression" that no code change explained — for four days. Two
  -- profraws from a 197-second suite was the fact that named it, and nothing was checking.
  --
  -- The floor is deliberately far below a healthy conduct (hundreds) and far above the broken
  -- one (2): this is a did-it-happen-at-all guard, not a count to tune.
  local recursion = #fs.glob(COV_DIR, "suite-*.profraw")
  if recursion < 20 then
    return { error = string.format(
      "the black-box layer measured only its own conductor: %d suite profraw(s). The subject is "
      .. "not instrumented, so every prova.bin child contributed nothing — check that "
      .. "PROVA_SUBJECT_BIN reaches the children and that %s/debug/prova is the build they run.",
      recursion, COV_DIR) }
  end

  -- Stage the linked executables out HERE — after the build and the suite, immediately before the
  -- report that cares. This used to run *before* the build, which is a state the build then undoes:
  -- `cargo build` writes `deps/prova-<hash>` and hardlinks it to `debug/prova`, so staging first and
  -- checking after asked deps to be bare across the one step guaranteed to repopulate it.
  --
  -- It passed locally and failed every CI run for four nights, which is the tell for an environment
  -- difference rather than a flake: cargo's shared build directory means the artifact does not
  -- always land in `deps/` on this machine, while a CI runner reliably puts it there. The guard was
  -- right; its position was wrong.
  --
  -- Staging the subject out does NOT remove it from the scan: `debug/prova` is a separate directory
  -- entry, and that hardlink is exactly what the black-box layer is supposed to measure.
  stage_execs(false)

  -- The basis this layer is about to be measured against, checked BEFORE it is measured. A test
  -- executable left in the scan is not a small error: it moves the denominator by ~6,000 lines and
  -- the percentage by ~17 points, and the number still looks perfectly plausible on the way out.
  local left = staged_execs_remaining()
  if #left > 0 then
    return { error = string.format(
      "%d linked executable(s) are still in the scan at black-box report time (%s). The layer "
      .. "would be measured against ~31,300 lines instead of ~25,300 — a basis the floor was "
      .. "never banked against, reading ~17 points low for no change in behavior. Staging out "
      .. "failed rather than found nothing to do.", #left, table.concat(left, ", ")) }
  end

  local blackbox = shipping_report()
  if blackbox.error then return { error = blackbox.error } end
  if stage(false) == 0 then
    return { error = "staging moved no suite profraws — the scan-root assumption broke again" }
  end
  stage_execs(true) -- the black-box layer has reported; nextest reuses these instead of relinking

  -- Layer 2, deputed: unit tests. Reported alone (the suite's profraws are staged aside); the
  -- test binaries this builds join the denominator from here on, which is honest for a layer
  -- whose own tests are what run.
  require("deputies").conduct({ "cargo", "llvm-cov", "nextest", "--workspace", "--no-report" },
    { cwd = prova.root, timeout = "1800s" })
  local stale = stale_objects(cov_build, stamp)
  if #stale > 0 then
    return { error = string.format(
      "%d instrumented object(s) in the scan are an earlier generation's (%s). The unit and merged layers would "
      .. "count their lines too, uncovered, so no percentage here would mean anything.",
      #stale, table.concat(stale, ", ")) }
  end
  local unit = fresh_report()

  -- The merge: suite profraws rejoin, one whole-bar total.
  stage(true)
  local merged = fresh_report()

  -- CUSTODY (docs/design/verifiers.md#reports-are-custody-not-visualization). The conduct has
  -- produced the answer to "which lines"; without this it is discarded, and the floor can refuse a
  -- regression while being unable to show what moved. That is not hypothetical — it is what made
  -- diagnosing this layer cost days.
  --
  -- Two forms of one fact, because the two readers differ: llvm-cov's own HTML for a person, the
  -- merged JSON for an agent (and for diffing two runs). Prova renders neither — llvm-cov does, and
  -- prova takes custody so `target/` being swept does not take the evidence with it.
  local html_dir = prova.root .. "/target/coverage-html"
  fs.remove_all(html_dir)
  local html = shell.run(
    { "cargo", "llvm-cov", "report", "--html", "--output-dir", html_dir,
      "--ignore-filename-regex", IGNORE_FILES },
    { cwd = prova.root, timeout = "600s" })
  local json_path = prova.root .. "/target/coverage-merged.json"
  fs.write(json_path, json.encode(merged))

  local forms = { json = json_path }
  -- llvm-cov writes a TREE at <output-dir>/html — a page per file, linked from an index. The whole
  -- tree is published (custody copies it and addresses its index.html), because copying the entry
  -- point alone would file a report with every link broken.
  --
  -- The HTML pass is one extra llvm-cov invocation over profdata that already exists. If it fails,
  -- the JSON still publishes: a missing human form is worth less than the whole report going away.
  if html.code == 0 and fs.exists(html_dir .. "/html/index.html") then
    forms.html = html_dir .. "/html"
  end

  report.publish{
    name = "coverage",
    summary = string.format("unit %.2f%% · black-box %.2f%% · merged %.2f%% (%d/%d lines)",
      pct(unit), pct(blackbox), pct(merged),
      merged.data[1].totals.lines.covered, merged.data[1].totals.lines.count),
    -- Named so a red ratchet can point at the evidence instead of leaving the reader to rebuild
    -- the conduct: these three are exactly the floors this artifact explains.
    explains = { "rust.coverage.unit", "rust.coverage.blackbox", "rust.coverage.lines" },
    forms = forms,
  }

  return { unit = unit, blackbox = blackbox, merged = merged }
end)


--- WHAT EACH LAYER WAS MEASURED AGAINST, banked beside what it measured.
---
--- A percentage is a fraction, and this conduct only ever banked the numerator's share. The
--- denominator — how many lines `cargo llvm-cov report` counted — is a property of the OBJECT
--- POPULATION in the scan dir at report time, not of the source: `report` takes no `--bin`/`--lib`
--- scoping, so it counts whatever instrumented artifacts happen to be there, and a later build can
--- evict or replace what an earlier report was measured against.
---
--- Measured 2026-08-19, four clean-slate conducts: the commit that BANKED the 86.37% floor
--- re-measures at 65.74% and counts 35,514 lines, where a strictly larger tree three days later
--- counts 29,824. The source did not shrink. Nothing regressed; the basis moved, and a ratchet
--- comparing across a moved basis reports a twenty-point fiction with total confidence.
---
--- This does not make the denominator stable — that is llvm-cov's to give and it does not. It
--- makes a moved basis LOUD and names it, so the failure says "your instrument changed" instead of
--- "your coverage collapsed", and so a floor can never again be banked against a basis nobody
--- checked. The header above records two earlier incidents diagnosed by hand, over four days and
--- three conducts; both would have been one line of output with this in place.
---
--- Re-banking is deliberate and reviewable: edit the table below in the same commit that edits the
--- floors, because the two are one measurement and must move together.
---
--- **Re-banked 2026-08-24 (29,814 → 31,298): one shared value, as before.** The rise is the
--- capabilities feature landing — ~1,500 coverable lines — and the three still agree, which is the
--- 2026-08-20 note's point and remains correct.
---
--- What this re-bank also settles: **the black-box layer's two basis regimes are transient vs steady
--- state, not a per-layer property.** A first attempt banked blackbox separately at 26,464 on the
--- strength of one conduct; the very next conduct measured it at 31,298 with an IDENTICAL numerator
--- (19,665 both times), which is the whole tell. The regimes are:
---
---   * **~26,500 (transient)** — only on the first conduct after the coverage generation is wiped or
---     the workspace is `cargo clean`ed, when nextest has never built here. Reads ~74%.
---   * **~31,300 (steady state)** — every conduct after one, because nextest's test-compiled
---     artifacts persist in the scan dir. `stage_execs` moves the linked EXECUTABLES out (and
---     `staged_execs_remaining` proves it), but the test-cfg `.rlib`s stay and carry their
---     `#[cfg(test)]` lines into the denominator. Reads ~63%.
---
--- The floors are banked in the steady state — correctly, and that was always the intent (the
--- 2026-08-20 re-bank says so: black-box 62.4 came from the regime WITH the test artifacts in scan).
--- Only the `staged_execs_remaining` comment below misstated it as the bare regime; it is corrected
--- there. Confirmation here: blackbox measures 62.83% against that 62.4 floor.
---
--- So a conduct that lands in the transient regime reads ~11 points HIGH — flattering, which is the
--- direction nobody investigates. Wiping the generation before measuring is therefore not a
--- clean-room courtesy; it changes the number.
---
--- Measured 2026-08-24 (prova 0.25.0), steady state: unit 22489/31298, blackbox 19665/31298,
--- merged 25329/31298.
---
--- **Re-banked 2026-09-02 (prova 0.26.1)** for the TLS change
--- (docs/design/architecture.md#tls-everywhere), which added ~1,100 instrumented lines and moved
--- the basis +3.6%. Steady state: unit 23256/32434, blackbox 20555/32434, merged 26248/32434.
---
--- Two consecutive conducts read the black-box layer at 32668 and then 32434 — the same ±0.7%
--- object-population jitter this whole guard exists to distinguish from a real basis move, and a
--- reminder that a single measurement is not the basis. All three layers are banked at 32434
--- rather than at whatever each happened to read: the tolerance below absorbs the jitter, and
--- three different numbers would have implied a per-layer difference the next conduct disproves.
---
--- **The FLOORS were deliberately left where they were.** All three still hold against the new
--- basis (unit 71.70 vs 71.9 ±1.0 · blackbox 63.37 vs 62.4 ±1.0 · merged 80.93 vs 80.9 ±0.5), so
--- re-banking them would have LOOSENED the unit floor by 0.2pp for no reason — a basis re-bank is
--- not an occasion to lower a bar that is being met.
---
--- **Re-banked 2026-10-30 (after prova 0.29.0)** for two legitimate additions of instrumented code:
--- resume phase 2 (`--reuse`, input-keyed reuse), which landed without a re-bank and has failed the
--- scheduled Coverage job since 2026-10-29 at 34713 lines (+7.0%), and the flake ledger plus
--- `prova stress` (docs/design/flakes.md), ~1,000 lines more. Two consecutive conducts in a fresh
--- workspace: the first read blackbox at 29910 (the transient regime — no nextest artifacts in the
--- scan yet) and unit/merged at 35685; the second, steady state, read all three at 35685: unit
--- 25636 (71.84%), blackbox 22539 (63.16%), merged 28786 (80.67%).
---
--- **The FLOORS are left where they are**, for the same reason as the 2026-09-02 re-bank: all three
--- still hold against the new basis (unit 71.84 vs 71.9 ±1.0 · blackbox 63.16 vs 62.4 ±1.0 · merged
--- 80.67 vs 80.9 ±0.5). Moving them would loosen unit and merged for no reason.
local BASIS = {
  -- layer      lines counted at bank time (2026-12-04, before 0.30.16, the second of two conducts: the STEADY
  --            regime the floors were banked in, never a first conduct after a wipe, which reads blackbox ~11 points
  --            high over ~33k lines). The 10-30 bank was 35685 for each; the source grew ~10.9k net lines since.
  --            Blackbox needed falsify --patch's own proofs (plant_test.lua) and the broker's graceful stop to clear.
  --            Re-banked 2026-12-09 for 0.30.22: unit and merged read 41500 (+2.3%, past the tolerance) after the
  --            adopter fixes added ~440 source lines (attest over records, backfill attribution, plant dirs); the
  --            percentages held (unit 75.39%, merged 82.63%, blackbox 61.71% against its 62.4 floor with 1.0
  --            tolerance, in the steady regime; the sweep's first conduct read blackbox 33805), so only the basis moves.
  --            Re-banked 2026-12-09 (ergon:E/coverage-first-conduct-short): blackbox now reports against the
  --            shipping binary alone (shipping_report), because the directory scan also counted the test-cfg .rlibs
  --            an earlier conduct's nextest left in deps, so it read two populations for identical code (~34k cold,
  --            ~42k warm) and the old 62.4 floor was banked on the inflated one. A cold conduct and the warm one after
  --            it both read 34176 lines (26143 and 26140 covered, 76.50% and 76.49%), and the floor holds at 76.49.
  --            Re-banked 2026-12-10 for 0.30.25: unit and merged read 42331 (+2.0%, at the tolerance) after the
  --            gate signals, artifact redaction and the registry-refusal classifier (~830 source lines). A warm
  --            conduct with E's target-dir fix (a7d8354): unit 31905 (75.37%), merged 35007 (82.70%), blackbox
  --            26499/34464 (76.89%, +0.8%, within tolerance). The percentages hold, so only the basis moves.
  --            Re-banked 2026-12-13 for 0.30.29: blackbox read 35120 (+2.8%, past the tolerance) and unit and merged
  --            43106 (+1.8%) after leaves_nothing, the typed timeouts and the bounded hold (src grew 2464 net lines
  --            since the 12-09 bank). The percentages hold or rise (unit 32465, 75.31%; blackbox 27216, 77.49%; merged
  --            35824, 83.11%), so only the basis moves.
  --            Re-banked 2026-12-14 for 0.30.31: unit and merged read 44293 (+2.8%) and blackbox 35981 (+2.5%) after
  --            pinned spec sources, the barrier's rounds and the Playwright reader (src grew 1848 net lines since the
  --            last bank). Every layer stays above its floor (unit 33186, 74.92%; blackbox 28148, 78.23%; merged
  --            36675, 82.80%), so only the basis moves.
  unit     = 44293,
  blackbox = 35981,
  merged   = 44293,
}

--- How far the basis may drift before the percentages stop being comparable. Small on purpose:
--- codegen jitter is fractions of a percent, and the incidents this exists for moved it by 15-20%.
local BASIS_TOLERANCE = 0.02

--- Check a layer's basis against its bank. Returns nil when it holds, else the sentence to fail on.
local function basis_drift(layer, rep)
  local banked = BASIS[layer]
  local measured = rep.data[1].totals.lines.count
  if not banked then
    return nil, string.format(
      "  basis      %-9s %6d lines measured, NOT BANKED — bank it in coverage_test.lua's BASIS "
      .. "table alongside the floor", layer, measured)
  end
  local drift = math.abs(measured - banked) / banked
  if drift <= BASIS_TOLERANCE then
    return nil, nil
  end
  return string.format(
    "the %s layer's measurement basis moved: %d lines counted, %d banked (%+.1f%%). A percentage "
    .. "measured against a different basis is NOT comparable to a floor measured against this one "
    .. "— `cargo llvm-cov report` counts whatever instrumented objects are in the scan dir, so the "
    .. "denominator is build state, not source. Re-measure and re-bank the floor AND the basis "
    .. "together (coverage_test.lua's BASIS table), or find what changed the object population.",
    layer, measured, banked, 100 * (measured - banked) / banked)
end

--- Per-file percent map from a full report.
local function by_file(rep)
  local out = {}
  for _, f in ipairs(rep.data[1].files or {}) do
    out[f.filename] = f.summary.lines.percent
  end
  return out
end

prova.test("whole-bar line coverage — unit AND black-box merged — does not regress past the baseline", {
  locks = { prova.writes("cargo") },
  requires = { "cargo-llvm-cov", "cargo-nextest" },
  covers = {
    "docs/design/verifiers.md#coverage-of-the-whole-bar",
    -- The conduct refuses to produce reports at all unless the subject writes a profile and the
    -- ordinary build tree does not, so a green assertion here entails a verified instrument.
    "docs/design/verifiers.md#coverage-proves-its-own-instrument",
  },
  proves = "unit-only coverage read modules/socket.rs at 2% while it owned a whole proof directory — a number that misleads at the edges is worse than none; the merged total is the bar prova actually holds",
}, function(t)
  local produced = t:use(conduct)
  t:expect(produced.error, produced.error or "conduct produced reports"):is_nil()
  -- The merge is real or the gate is lying: identical-to-the-decimal layer totals mean a report
  -- read cached or half-invisible data (it happened three ways before this assert existed).
  t:expect(pct(produced.merged) == pct(produced.unit) and pct(produced.unit) == pct(produced.blackbox),
    "unit, blackbox, and merged are identical — the reports are not seeing distinct profraw sets"
  ):is_false()
  -- Before the ratchet, never after: a moved basis makes the percentage incomparable, and
  -- reporting that as a coverage regression is the exact fiction this guard exists to stop.
  local drift, note = basis_drift("merged", produced.merged)
  if note then print(note) end
  t:expect(drift, drift or "the merged layer's basis is the one the floor was banked against")
    :is_nil()

  measure.ratchet(t, "rust.coverage.lines", pct(produced.merged), {
    set = "quality", direction = "higher_is_better",
  })
end)

prova.test("each layer's coverage holds on its own — and the delta names where unit tests are owed", {
  locks = { prova.writes("cargo") },
  requires = { "cargo-llvm-cov", "cargo-nextest" },
  covers = "docs/design/agent-ergonomics.md#coverage-denominator-is-not-reproducible",
  proves = "the delta is the signal: proven-black-box but unit-naked files are behavior with no fast local feedback — the granular-unit-test worklist, computed rather than guessed",
}, function(t)
  local produced = t:use(conduct)
  t:expect(produced.error, produced.error or "conduct produced reports"):is_nil()

  -- The exclusion is a regex in a shell argument — a typo silently measures everything again and
  -- the floors drift back down for a reason nobody can see. Assert the denominator directly.
  local measured_xtask = {}
  for file in pairs(by_file(produced.merged)) do
    if file:match("/xtask/") then measured_xtask[#measured_xtask + 1] = file end
  end
  t:expect(measured_xtask, "build automation is not shipped code and is not in the denominator")
    :has_length(0)

  -- Each layer's DENOMINATOR, printed before any ratchet fires. A percent alone cannot be
  -- diagnosed: this proof's own header records two separate incidents where a layer moved several
  -- points with no behavior change anywhere, because instrumented objects entered or left the scan
  -- and the denominator moved underneath it. Printed BEFORE the assertions on purpose — a failing
  -- ratchet aborts the body, so anything printed after it is missing on exactly the runs that need
  -- it (the unit-owed worklist below has been invisible for days for this reason).
  for _, layer in ipairs({ { "unit", produced.unit }, { "blackbox", produced.blackbox },
                           { "merged", produced.merged } }) do
    local tot = layer[2].data[1].totals.lines
    print(string.format("  layer %-9s %6.2f%%  %6d/%-6d lines  %4d files",
      layer[1], tot.percent, tot.covered, tot.count, #(layer[2].data[1].files or {})))
  end

  for _, layer in ipairs({ { "unit", produced.unit }, { "blackbox", produced.blackbox } }) do
    local drift, note = basis_drift(layer[1], layer[2])
    if note then print(note) end
    t:expect(drift, drift or layer[1] .. "'s basis is the one its floor was banked against")
      :is_nil()
  end

  measure.ratchet(t, "rust.coverage.unit", pct(produced.unit), {
    set = "quality", direction = "higher_is_better",
  })
  measure.ratchet(t, "rust.coverage.blackbox", pct(produced.blackbox), {
    set = "quality", direction = "higher_is_better",
  })
  -- The worklist: files the proofs exercise heavily that unit tests barely touch.
  local unit_files = by_file(produced.unit)
  local rows = {}
  for file, bb in pairs(by_file(produced.blackbox)) do
    local u = unit_files[file] or 0
    if bb - u >= 40 then
      rows[#rows + 1] = { file = file, delta = bb - u, bb = bb, u = u }
    end
  end
  table.sort(rows, function(a, b) return a.delta > b.delta end)
  for i = 1, math.min(#rows, 10) do
    local r = rows[i]
    print(string.format("  unit-owed  %-60s black-box %5.1f%% · unit %5.1f%%",
      r.file:gsub(prova.root .. "/", ""), r.bb, r.u))
  end
end)
