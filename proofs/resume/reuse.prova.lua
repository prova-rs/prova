--- `--reuse` (docs/plans/resume.md#phase-2), black-box: input-keyed reuse ACROSS trees.
---
--- The contract, in one line: **a leaf that declares `inputs` carries a prior PASS forward when those
--- inputs (and its declaring file, and prova) are byte-identical — even though the rest of the tree
--- moved — and the record says it was carried on its inputs, never that it ran, nor that the tree
--- was identical.** A leaf that declares nothing always executes; a failure is never carried.
---
--- The sandbox is a git-tracked package: `keyed` declares `inputs = { "src/a.txt" }`, `plain`
--- declares nothing, and `flaky` declares the same input but is red on its first execution. Each
--- counts its executions in a file OUTSIDE the repository, so a carried proof is SEEN not to run.

local sandbox = prova.fixture("reuse-sandbox", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg = root .. "/pkg"
  local counts = root .. "/counts"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(pkg .. "/src")
  fs.mkdir(counts)
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/src/a.txt", "alpha\n")
  fs.write(pkg .. "/src/b.txt", "unrelated\n")
  fs.write(pkg .. "/proofs/widget_test.lua", string.format([[
local function bump(name)
  local path = %q .. "/" .. name
  local n = fs.exists(path) and tonumber(fs.read(path)) or 0
  fs.write(path, tostring(n + 1))
  return n + 1
end

prova.test("keyed", { inputs = { "src/a.txt" }, tags = { "claim:x/keyed" } }, function(t)
  bump("keyed")
  t:expect(fs.read(prova.root .. "/src/a.txt")):contains("alpha")
end)
prova.test("plain", function(t) bump("plain"); t:expect(1):equals(1) end)
prova.test("flaky", { inputs = { "src/a.txt" } }, function(t)
  t:expect(bump("flaky") >= 2, "red on its first execution only"):is_true()
end)
]], counts))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  return { pkg = pkg, counts = counts }
end)

--- `prova` in the package, stderr folded in: the one-line account and the refusals are stderr.
local function run(pkg, args)
  return shell.run(prova.bin .. " " .. (args or ""), {
    cwd = pkg,
    env = { PROVA_VAR_DIR = "" },
    merge_stderr = true,
  })
end

local function count(sb, name)
  local path = sb.counts .. "/" .. name
  return fs.exists(path) and tonumber(fs.read(path)) or 0
end

local function record(sb)
  return json.decode(fs.read(sb.pkg .. "/.prova/var/last-run.json"))
end

prova.test("an input-declaring pass is carried across an unrelated edit, and only it", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  local first = run(sb.pkg)
  t:expect(first.stdout, "the flake is red on the first run"):contains("1 failed")
  local first_id = record(sb).run_id

  -- An UNRELATED tracked file moves: the tree is no longer the one the passes were earned over.
  fs.write(sb.pkg .. "/src/b.txt", "edited\n")
  local resume = run(sb.pkg, "--resume")
  t:expect(resume.code, "same-tree resume refuses a moved tree"):equals(78)

  local r = run(sb.pkg, "--reuse")
  t:expect(r.code, "green once the flake passes:\n" .. r.stdout):equals(0)
  t:expect(r.stdout, "names the kind of reuse"):contains("1 reused (inputs unchanged)")
  t:expect(r.stdout, "never claims the tree was the same"):never():contains("same tree")
  t:expect(r.stdout, "one line of account"):contains("--reuse: 1 of 2 input-declared leaves carried forward")
  t:expect(count(sb, "keyed"), "the carried proof did NOT execute again"):equals(1)
  t:expect(count(sb, "plain"), "a leaf declaring nothing always executes"):equals(2)
  t:expect(count(sb, "flaky"), "a failure is never carried — it executed again"):equals(2)

  local rec = record(sb)
  t:expect(rec.executed["widget_test › keyed"], "spelled reused, never passed"):equals("reused")
  t:expect(rec.reused_from["widget_test › keyed"], "naming the run that executed it"):equals(first_id)
  t:expect(rec.reused_inputs["widget_test › keyed"] ~= nil, "and that its INPUTS carried it"):is_true()
  t:expect(rec.reused_inputs["widget_test › flaky"], "an executed leaf is not reused"):equals(nil)
  t:expect(rec.executed["widget_test › flaky"]):equals("passed")
  t:expect(rec.summary.reused_inputs, "counted apart"):equals(1)
  t:expect(rec.executed_ms["widget_test › keyed"], "a reused leaf has no time of its own: it did not run"):is_nil()
  t:expect(type(rec.executed_ms["widget_test › flaky"]), "an executed one has"):equals("number")
  local second_id = rec.run_id

  -- Reuse of a reuse keeps each pass's ORIGIN: the run that executed it.
  local again = run(sb.pkg, "--reuse --format json")
  local said
  for line in again.stdout:gmatch("[^\n]+") do
    local ok, e = pcall(json.decode, line)
    if ok and type(e) == "table" and e.path == "keyed" then said = e end
  end
  t:expect(said ~= nil, "the stream says the carried leaf:\n" .. again.stdout):is_true()
  t:expect(said.type):equals("node_reused")
  t:expect(said.warrant, "carried by its inputs, not the tree"):equals("inputs")
  t:expect(said.from, "and the run that executed it"):equals(first_id)
  rec = record(sb)
  t:expect(rec.summary.reused_inputs, "both carried"):equals(2)
  t:expect((rec.claims["x/keyed"] or {}).verdict, "its claim still counts"):equals("proven")
  t:expect(rec.reused_from["widget_test › keyed"], "still the first run"):equals(first_id)
  t:expect(rec.reused_from["widget_test › flaky"], "the run where it went green"):equals(second_id)

  -- The declared input itself moves: the key changes, so it executes again.
  fs.write(sb.pkg .. "/src/a.txt", "alpha, edited\n")
  local moved = run(sb.pkg, "--reuse")
  t:expect(moved.code, moved.stdout):equals(0)
  t:expect(moved.stdout, "nothing carried over changed inputs"):never():contains("reused")
  t:expect(count(sb, "keyed"), "an edited input executes"):equals(2)
  t:expect(count(sb, "flaky")):equals(3)
end)

prova.test("without --reuse nothing is carried, though every pass is filed", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  run(sb.pkg)
  local plain = run(sb.pkg)
  t:expect(plain.stdout, "a plain run executes everything"):never():contains("reused")
  t:expect(count(sb, "keyed")):equals(2)
  -- `flaky` failed in the first run and passed in the second over the SAME tree: a flake, so its
  -- pass is not evidence and is never filed — only `keyed` seeded the store.
  t:expect(plain.stdout, "the second run calls the flake what it is"):contains("1 FLAKY")
  local r = run(sb.pkg, "--reuse")
  t:expect(r.stdout, "the plain runs seeded the store"):contains("1 reused (inputs unchanged)")
  t:expect(count(sb, "keyed")):equals(2)
end)

prova.test("--reuse refuses where carrying would be dishonest", {
  requires = { "git" },
}, function(t)
  local sb = t:use(sandbox)
  run(sb.pkg)
  local banked = run(sb.pkg, "--reuse --update-baseline")
  t:expect(banked.code, "a reused test took no measurement"):equals(78)
  t:expect(banked.stdout):contains("--reuse: --update-baseline")
  local falsify = run(sb.pkg, "--reuse --falsify")
  t:expect(falsify.code, "a falsify pass is a killed mutant"):equals(78)
  t:expect(count(sb, "keyed"), "and nothing ran"):equals(1)
end)

prova.test("a file changed behind a link in the declared inputs executes the leaf again", {
  requires = { "git", "ln" },
}, function(t)
  -- The way a package shares another's sources: `kit/proto` is a link to a directory beside it, and the leaf
  -- declares what it reads by the path it reads.
  local dir = t:tempdir()
  local pkg, runs = dir .. "/pkg", dir .. "/runs"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(pkg .. "/proto")
  fs.mkdir(pkg .. "/kit")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/proto/a.proto", "one\n")
  shell.run({ "ln", "-s", "../proto", pkg .. "/kit/proto" }, { check = true })
  fs.write(pkg .. "/proofs/linked_test.lua", string.format([[
prova.test("linked", { inputs = { "kit/**" } }, function(t)
  fs.write(%q, (fs.exists(%q) and fs.read(%q) or "") .. fs.read(prova.root .. "/kit/proto/a.proto"))
  t:expect(1):equals(1)
end)
]], runs, runs, runs))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  t:expect(run(pkg).code):equals(0)
  t:expect(run(pkg, "--reuse").code):equals(0)
  t:expect(fs.read(runs), "nothing changed: carried"):equals("one\n")
  fs.write(pkg .. "/proto/a.proto", "two\n")
  t:expect(run(pkg, "--reuse").code):equals(0)
  t:expect(fs.read(runs), "the file behind the link changed: it ran over the new bytes"):equals("one\ntwo\n")
end)

prova.test("a misdeclared `inputs` is refused, never silently ignored", function(t)
  local dir = t:tempdir()
  fs.write(dir .. "/prova.toml", '[run]\nproofs = ["."]\n')
  fs.write(dir .. "/bad_test.lua", 'prova.test("x", { inputs = "src/a.txt" }, function(t) end)\n')
  local r = run(dir)
  t:expect(r.code ~= 0, r.stdout):is_true()
  t:expect(r.stdout, "teaches the shape"):contains("inputs lists the package-relative paths/globs")
end)

--- `tools` (inputs-v3): a declared tool's answer is part of the key, because a toolchain lives
--- outside the tree. The tool here is `cat` of a file OUTSIDE the package, which stands in for a
--- compiler upgraded under an unchanged tree: same answer, carried; another answer, executes.
local tooled = prova.fixture("reuse-tooled", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg, counts, version = root .. "/pkg", root .. "/counts", root .. "/toolchain-version"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(pkg .. "/src")
  fs.mkdir(counts)
  fs.write(version, "rustc 1.100.0-nightly (34baba539 2026-08-16)\n")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/src/a.txt", "alpha\n")
  fs.write(pkg .. "/proofs/widget_test.lua", string.format([[
local function bump(name)
  local path = %q .. "/" .. name
  local n = fs.exists(path) and tonumber(fs.read(path)) or 0
  fs.write(path, tostring(n + 1))
end
prova.test("compiled", { inputs = { "src/a.txt" }, tools = { "cat %s" } }, function(t)
  bump("compiled")
  t:expect(1):equals(1)
end)
prova.test("broken-tool", { inputs = { "src/a.txt" }, tools = { "false" } }, function(t)
  bump("broken-tool")
  t:expect(1):equals(1)
end)
]], counts, version))
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  return { pkg = pkg, counts = counts, version = version }
end)

prova.test("a declared tool's answer keys the reuse: another toolchain executes again", {
  requires = { "git" },
}, function(t)
  local sb = t:use(tooled)
  run(sb.pkg)
  local same = run(sb.pkg, "--reuse")
  t:expect(same.code, same.stdout):equals(0)
  t:expect(count(sb, "compiled"), "the same toolchain carries the pass"):equals(1)

  -- Nothing in the tree moves; only the tool's answer does.
  fs.write(sb.version, "rustc 1.100.0-nightly (67854e511 2026-08-15)\n")
  local upgraded = run(sb.pkg, "--reuse")
  t:expect(upgraded.code, upgraded.stdout):equals(0)
  t:expect(count(sb, "compiled"), "another toolchain is another question: it executes"):equals(2)
end)

prova.test("a tool that gives no answer is said by name, and its leaf executes", {
  requires = { "git" },
}, function(t)
  local sb = t:use(tooled)
  run(sb.pkg)
  local r = run(sb.pkg, "--reuse")
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "the refusal names the tool"):contains('--reuse: tool "false" exited')
  t:expect(count(sb, "broken-tool"), "never carried on a version nobody read"):equals(2)
end)

prova.test("a misdeclared `tools` is refused, never silently ignored", function(t)
  local dir = t:tempdir()
  fs.write(dir .. "/prova.toml", '[run]\nproofs = ["."]\n')
  fs.write(dir .. "/bad_test.lua", 'prova.test("x", { inputs = { "a" }, tools = "rustc -vV" }, function(t) end)\n')
  local r = run(dir)
  t:expect(r.code ~= 0, r.stdout):is_true()
  t:expect(r.stdout, "teaches the shape"):contains("tools lists the command lines")
end)

--- `inputs = { "cargo:dep-info" }`: a cargo leaf keyed on what cargo itself recorded reading
--- (ergon:E/prova-inputs-from-dep-info). The sandbox is a real one-crate workspace: its lib
--- `include_str!`s a proto at the package root, and its build script names that proto dir with
--- rerun-if-changed. A docs edit is carried; a proto edit, read through both holes a glob would miss,
--- executes again.
local crate = prova.fixture("reuse-crate", Scope.Test, function(ctx)
  local root = ctx:tempdir()
  local pkg, counts = root .. "/pkg", root .. "/counts"
  fs.mkdir(pkg .. "/proofs")
  fs.mkdir(pkg .. "/src")
  fs.mkdir(pkg .. "/proto")
  fs.mkdir(pkg .. "/docs")
  fs.mkdir(counts)
  fs.write(pkg .. "/Cargo.toml", '[package]\nname = "k"\nversion = "0.1.0"\nedition = "2021"\n[workspace]\n')
  fs.write(pkg .. "/build.rs", 'fn main() { println!("cargo:rerun-if-changed=proto"); }\n')
  fs.write(pkg .. "/src/lib.rs", 'pub const X: &str = include_str!("../proto/x.proto");\n')
  fs.write(pkg .. "/proto/x.proto", "message X {}\n")
  fs.write(pkg .. "/docs/readme.md", "prose\n")
  fs.write(pkg .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(pkg .. "/proofs/build_test.lua", string.format([[
prova.test("builds", { inputs = { "cargo:dep-info", "Cargo.toml" } }, function(t)
  local path = %q .. "/builds"
  local n = fs.exists(path) and tonumber(fs.read(path)) or 0
  fs.write(path, tostring(n + 1))
  local r = shell.run({ "cargo", "build", "--offline", "-q" }, { cwd = prova.root, timeout = "300s" })
  t:expect(r.code, r.stderr or ""):equals(0)
end)
]], counts))
  fs.write(pkg .. "/.gitignore", "target/\n")
  shell.run({ "git", "init", "-q" }, { cwd = pkg, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = pkg, check = true })
  return { pkg = pkg, counts = counts }
end)

--- The sandbox builds into its own target dir: the host's CARGO_TARGET_DIR and build-dir would
--- point every sandbox's dep-info at one shared place. PROVA_HORAI=0: a wrapped build waits for one
--- of the host's slots (up to 300s) before cargo starts, so on a full host the leaf's own 300s bound
--- passed with nothing built. What a leaf's build read is this file's subject, never the host's load.
local function cargo_run(pkg, args)
  return shell.run(prova.bin .. " " .. (args or ""), {
    cwd = pkg,
    env = { PROVA_VAR_DIR = "", PROVA_HORAI = "0", CARGO_TARGET_DIR = pkg .. "/target", CARGO_BUILD_BUILD_DIR = pkg .. "/target" },
    merge_stderr = true,
  })
end

prova.test("a cargo leaf keyed on its dep-info: docs carried, an include_str!'d proto re-executes", {
  requires = { "git", "cargo" },
}, function(t)
  local sb = t:use(crate)
  local first = cargo_run(sb.pkg, "--reuse")
  t:expect(first.code, first.stdout):equals(0)
  t:expect(count(sb, "builds"), "the first run executes"):equals(1)
  local second = cargo_run(sb.pkg, "--reuse")
  t:expect(second.stdout, "its pass was filed with what its own build read, and carries"):contains("1 reused (inputs unchanged)")
  t:expect(count(sb, "builds")):equals(1)

  fs.write(sb.pkg .. "/docs/readme.md", "prose, edited\n")
  local docs = cargo_run(sb.pkg, "--reuse")
  t:expect(docs.stdout, "a doc no build read is carried"):contains("1 reused (inputs unchanged)")
  t:expect(count(sb, "builds")):equals(1)

  fs.write(sb.pkg .. "/proto/x.proto", "message X { int32 a = 1; }\n")
  local proto = cargo_run(sb.pkg, "--reuse")
  t:expect(proto.code, proto.stdout):equals(0)
  t:expect(count(sb, "builds"), "a file rustc and the build script read executes again"):equals(2)
end)

--- A path dependency in a sibling checkout (D m/60136): Cargo.lock records it with no hash, so an
--- edit there moves nothing the lock or tools key. Its sources are read outside the root, so they
--- join the read set by absolute path and contents, and the edit executes the leaf again.
prova.test("a cargo leaf keyed on its dep-info: an edit in a path dependency outside the root re-executes", {
  requires = { "git", "cargo" },
}, function(t)
  local sb = t:use(crate)
  local sibling = sb.pkg .. "/../sibling"
  fs.mkdir(sibling .. "/src")
  fs.write(sibling .. "/Cargo.toml", '[package]\nname = "s"\nversion = "0.1.0"\nedition = "2021"\n')
  fs.write(sibling .. "/src/lib.rs", "pub fn s() {}\n")
  fs.write(sb.pkg .. "/Cargo.toml",
    '[package]\nname = "k"\nversion = "0.1.0"\nedition = "2021"\n[dependencies]\ns = { path = "../sibling" }\n[workspace]\n')
  t:expect(cargo_run(sb.pkg, "--reuse").code):equals(0)
  local carried = cargo_run(sb.pkg, "--reuse")
  t:expect(carried.stdout, "unchanged, it is carried"):contains("1 reused (inputs unchanged)")
  t:expect(count(sb, "builds")):equals(1)

  fs.write(sibling .. "/src/lib.rs", "pub fn s() -> u8 { 1 }\n")
  local edited = cargo_run(sb.pkg, "--reuse")
  t:expect(edited.code, edited.stdout):equals(0)
  t:expect(count(sb, "builds"), "an edit no lock pins executes again"):equals(2)
end)

--- The build dir is not this leaf's alone (L m/60180 must 2). The leaf runs the crate's tests, and
--- then another command's build leaves the dir without its test units (here, a clean and a plain
--- build). A test file is edited to fail. The stored reads are what the leaf's own run read, tests/
--- included, so the edit executes it and its red is seen, never a stale pass carried.
prova.test("a cargo leaf keyed on its dep-info: its own reads hold after another command leaves the build dir", {
  requires = { "git", "cargo" },
}, function(t)
  local sb = t:use(crate)
  fs.mkdir(sb.pkg .. "/tests")
  fs.write(sb.pkg .. "/tests/x.rs", "#[test]\nfn x() {}\n")
  fs.write(sb.pkg .. "/proofs/build_test.lua", string.format([[
prova.test("builds", { inputs = { "cargo:dep-info", "Cargo.toml" } }, function(t)
  local path = %q .. "/builds"
  local n = fs.exists(path) and tonumber(fs.read(path)) or 0
  fs.write(path, tostring(n + 1))
  local r = shell.run({ "cargo", "test", "--offline", "-q" }, { cwd = prova.root, timeout = "300s" })
  t:expect(r.code, r.stderr or ""):equals(0)
end)
]], sb.counts))
  t:expect(cargo_run(sb.pkg, "--reuse").code):equals(0)
  local carried = cargo_run(sb.pkg, "--reuse")
  t:expect(carried.stdout, "its pass was filed with its own reads, and carries"):contains("1 reused (inputs unchanged)")
  t:expect(count(sb, "builds")):equals(1)

  local env = { CARGO_TARGET_DIR = sb.pkg .. "/target", CARGO_BUILD_BUILD_DIR = sb.pkg .. "/target" }
  shell.run({ "cargo", "clean", "-q" }, { cwd = sb.pkg, env = env, check = true })
  -- Through env(1), so the conductor runs it bare too, as cargo_run does.
  shell.run({ "env", "cargo", "build", "--offline", "-q" }, { cwd = sb.pkg, env = env, check = true })
  fs.write(sb.pkg .. "/tests/x.rs", "#[test]\nfn x() { panic!(\"edited to fail\") }\n")

  local edited = cargo_run(sb.pkg, "--reuse")
  t:expect(count(sb, "builds"), "a test file its own run read executes again"):equals(2)
  t:expect(edited.code ~= 0, "and its red is seen, never a stale pass: " .. edited.stdout):is_true()
end)

--- The build dir prova reads may hold another tree's units (ergon:E/dep-info-leafs-own-build-dir,
--- L m/60705). Here another checkout of the crate, whose lib reads src/old.rs, built into the dir
--- prova reads, and the leaf's own cargo builds elsewhere (its own CARGO_TARGET_DIR). Dep-info paths
--- are relative, so that checkout's units would read as this tree's, and its build-script unit is
--- genuinely fresh here (build.rs is the same). Prova sees the leaf's command name its own dir, so
--- the pass isn't filed, said by name, and an edit to src/new.rs, which only the leaf's build read,
--- executes the leaf again.
prova.test("a cargo leaf keyed on its dep-info: a build dir another checkout left is never read as this tree's", {
  requires = { "git", "cargo" },
}, function(t)
  local sb = t:use(crate)
  local other = sb.pkg .. "/../other"
  fs.mkdir(other .. "/src")
  fs.mkdir(other .. "/proto")
  fs.write(other .. "/Cargo.toml", fs.read(sb.pkg .. "/Cargo.toml"))
  fs.write(other .. "/build.rs", fs.read(sb.pkg .. "/build.rs"))
  fs.write(other .. "/proto/x.proto", "message X {}\n")
  fs.write(other .. "/src/lib.rs", 'mod old;\npub const X: &str = include_str!("../proto/x.proto");\n')
  fs.write(other .. "/src/old.rs", "pub fn old() {}\n")
  local env = { CARGO_TARGET_DIR = sb.pkg .. "/target", CARGO_BUILD_BUILD_DIR = sb.pkg .. "/target" }
  shell.run({ "env", "cargo", "build", "--offline", "-q" }, { cwd = other, env = env, check = true })

  fs.write(sb.pkg .. "/src/lib.rs", 'mod new;\npub const X: &str = include_str!("../proto/x.proto");\n')
  fs.write(sb.pkg .. "/src/new.rs", "pub fn new() {}\n")
  fs.write(sb.pkg .. "/proofs/build_test.lua", string.format([[
prova.test("builds", { inputs = { "cargo:dep-info", "Cargo.toml" } }, function(t)
  local path = %q .. "/builds"
  local n = fs.exists(path) and tonumber(fs.read(path)) or 0
  fs.write(path, tostring(n + 1))
  local own = prova.root .. "/leaf-target"
  local r = shell.run({ "cargo", "build", "--offline", "-q" },
    { cwd = prova.root, timeout = "300s", env = { CARGO_TARGET_DIR = own, CARGO_BUILD_BUILD_DIR = own } })
  t:expect(r.code, r.stderr or ""):equals(0)
end)
]], sb.counts))
  local first = cargo_run(sb.pkg, "--reuse")
  t:expect(first.code, first.stdout):equals(0)
  -- The leaf's env sets two dir variables, and a Lua table has no order, so match the words every reason ends with.
  t:expect(first.stdout, "the leaf's own build dir is seen, and its pass isn't filed")
    :contains("so its cargo may have built outside the dir prova reads")

  fs.write(sb.pkg .. "/src/new.rs", "pub fn new() -> u8 { 1 }\n")
  local edited = cargo_run(sb.pkg, "--reuse")
  t:expect(edited.code, edited.stdout):equals(0)
  t:expect(count(sb, "builds"), "nothing was filed from another tree's reads, so the leaf executes again"):equals(2)
end)

--- The leaf's file: it counts its executions, builds in-tree with argv cargo, then runs `extra` (Lua source).
local function leaf(sb, extra)
  fs.write(sb.pkg .. "/proofs/build_test.lua", string.format([[
prova.test("builds", { inputs = { "cargo:dep-info", "Cargo.toml" } }, function(t)
  local path = %q .. "/builds"
  local n = fs.exists(path) and tonumber(fs.read(path)) or 0
  fs.write(path, tostring(n + 1))
  local r = shell.run({ "cargo", "build", "--offline", "-q" }, { cwd = prova.root, timeout = "300s" })
  t:expect(r.code, r.stderr or ""):equals(0)
  %s
end)
]], sb.counts, extra))
end

--- An allow-list (E m/62443, L m/62447, D m/62449): a run files `cargo:dep-info` only when every
--- command it launched is argv cargo running a build verb (build, check, clippy, test, doc, fmt,
--- bench, `nextest run`). Reviewers found seven ways a command runs cargo in another workspace that
--- no word-parse reads; each, and `cargo run` and an alias, is a command prova can't read. Here the
--- leaf builds in-tree, then runs cargo in another checkout (sharing the dir prova reads, as the
--- leaf's env hands down) by one of those doors: the pass isn't filed, said once by name, naming
--- that command, and the next run executes the leaf again.
local escapes = {
  { "sh -c", [[shell.run({ "sh", "-c", "cd ../other && cargo build --offline -q" }, { cwd = prova.root })]],
    "a command prova can't read ran: `sh -c cd ../other && cargo build --offline -q`" },
  { "a shell string", [[shell.run("cd ../other&&cargo build --offline -q", { cwd = prova.root })]],
    "a command prova can't read ran: `cd ../other&&cargo build --offline -q` (a shell string)" },
  { "a script", [[shell.run({ "./build.sh" }, { cwd = prova.root })]], "a command prova can't read ran: `./build.sh`" },
  { "make", [[shell.run({ "make", "-s" }, { cwd = prova.root })]], "a command prova can't read ran: `make -s`" },
  { "a subshell", [[shell.run("(cd ../other && cargo build --offline -q)", { cwd = prova.root })]],
    "(a shell string)" },
  { "pushd", [[shell.run("pushd ../other >/dev/null && cargo build --offline -q", { cwd = prova.root })]],
    "a command prova can't read ran: `pushd ../other" },
  { "env -C", [[shell.run({ "env", "-C", "../other", "cargo", "build", "--offline", "-q" }, { cwd = prova.root })]],
    "a command prova can't read ran: `env -C ../other cargo build --offline -q`" },
  { "cargo run", [[shell.run({ "cargo", "run", "--offline", "-q" }, { cwd = prova.root })]],
    "`cargo run` runs arbitrary code: `cargo run --offline -q`" },
  { "cargo xtask", [[shell.run({ "cargo", "xtask" }, { cwd = prova.root })]],
    "`cargo xtask` is an alias or external subcommand: `cargo xtask`" },
}
for _, e in ipairs(escapes) do
  local name, extra, reason = e[1], e[2], e[3]
  prova.test("a cargo leaf keyed on its dep-info: a command prova can't read files nothing (" .. name .. ")", {
    requires = { "git", "cargo", "make" },
  }, function(t)
    local sb = t:use(crate)
    local other = sb.pkg .. "/../other"
    fs.mkdir(other .. "/src")
    fs.write(other .. "/Cargo.toml", '[package]\nname = "o"\nversion = "0.1.0"\nedition = "2021"\n[workspace]\n')
    fs.write(other .. "/src/main.rs", "fn main() {}\n")
    fs.write(sb.pkg .. "/build.sh", "#!/bin/sh\ncd ../other && cargo build --offline -q\n")
    shell.run({ "chmod", "+x", sb.pkg .. "/build.sh" }, { check = true })
    fs.write(sb.pkg .. "/Makefile", "all:\n\tcd ../other && cargo build --offline -q\n")
    leaf(sb, extra)
    local first = cargo_run(sb.pkg, "--reuse")
    t:expect(first.code, first.stdout):equals(0)
    t:expect(first.stdout, "said by name, naming the command"):contains(reason)
    t:expect(first.stdout, "said once"):contains("its passes are not filed, so they execute next time")
    local again = cargo_run(sb.pkg, "--reuse")
    t:expect(again.stdout, "nothing was filed, so nothing carries"):never():contains("1 reused (inputs unchanged)")
    t:expect(count(sb, "builds"), "the leaf executes again"):equals(2)
  end)
end

--- The allowed verbs, as argv cargo in the tree, still file and carry.
local allowed = {
  { "cargo clippy", [[shell.run({ "cargo", "clippy", "--offline", "-q" }, { cwd = prova.root, check = true })]], "cargo" },
  { "cargo nextest run", [[shell.run({ "cargo", "nextest", "run", "--offline", "--no-tests=pass" }, { cwd = prova.root, check = true })]],
    "cargo-nextest" },
}
for _, a in ipairs(allowed) do
  local name, extra, tool = a[1], a[2], a[3]
  prova.test("a cargo leaf keyed on its dep-info: argv " .. name .. " in the tree still files", {
    requires = { "git", "cargo", tool },
  }, function(t)
    local sb = t:use(crate)
    leaf(sb, extra)
    local first = cargo_run(sb.pkg, "--reuse")
    t:expect(first.code, first.stdout):equals(0)
    t:expect(first.stdout, "nothing refused"):never():contains("its passes are not filed")
    local again = cargo_run(sb.pkg, "--reuse")
    t:expect(again.stdout, "its pass was filed, and carries"):contains("1 reused (inputs unchanged)")
    t:expect(count(sb, "builds")):equals(1)
  end)
end

--- A `cargo:dep-info` leaf leaves the toolchain's sysroot out as pinned by tools, so its key always
--- asks `rustc -vV`, declared or not (D m/60432). Here the leaf declares no tools, and a `rustc` on
--- PATH answers -vV with a commit hash read from a file, passing every other call to the real one.
--- Moving only that answer executes the leaf again.
prova.test("a cargo leaf keyed on its dep-info: another toolchain executes it, with no tools declared", {
  requires = { "git", "cargo", "rustc" },
}, function(t)
  local sb = t:use(crate)
  local bin, hash = sb.pkg .. "/../bin", sb.pkg .. "/../hash"
  fs.mkdir(bin)
  fs.write(hash, "aaaa\n")
  local real = shell.run({ "sh", "-c", "command -v rustc" }, { check = true }).stdout:gsub("%s+$", "")
  fs.write(bin .. "/rustc", string.format([[#!/bin/sh
if [ "$1" = "-vV" ]; then
  %s -vV | sed "s/^commit-hash: .*/commit-hash: $(cat %s)/"
else
  exec %s "$@"
fi
]], real, hash, real))
  shell.run({ "chmod", "+x", bin .. "/rustc" }, { check = true })
  local path = bin .. ":" .. (os.getenv("PATH") or "")
  local function go()
    return shell.run(prova.bin .. " --reuse", {
      cwd = sb.pkg,
      env = { PROVA_VAR_DIR = "", PROVA_HORAI = "0", CARGO_TARGET_DIR = sb.pkg .. "/target",
              CARGO_BUILD_BUILD_DIR = sb.pkg .. "/target", PATH = path },
      merge_stderr = true,
    })
  end
  t:expect(go().code):equals(0)
  local same = go()
  t:expect(same.stdout, "the same toolchain carries it"):contains("1 reused (inputs unchanged)")
  t:expect(count(sb, "builds")):equals(1)

  fs.write(hash, "bbbb\n")
  local moved = go()
  t:expect(moved.code, moved.stdout):equals(0)
  t:expect(count(sb, "builds"), "another rustc -vV executes it, though the leaf declared no tools"):equals(2)
end)
