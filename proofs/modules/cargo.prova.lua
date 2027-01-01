--- `prova.cargo`, black-box on a real workspace (docs/plans/module-proofs.md#phases, phase 2): a
--- change conducts exactly the modules it can reach, and every other module's account is served
--- from the conduct cache.
---
--- The workspace: `a → b → c`. `c` EMBEDS `data/x.txt` (`include_str!`, outside every crate, so only
--- rustc's dep-info knows it); `b`'s TESTS read `data/y.txt` at run time (`[modules] reads`). Each
--- crate has one test and its own `proofs/` adopting its account with `cargo.verify`; `a`'s second
--- test reads an env var only `cargo.configure{ run = { env = … } }` hands the conduct. The adapter
--- prints one line per run: "N module(s) conducted, M served". A fourth member, `d`, has tests
--- and no proofs/: it is no module, and the counts prove it is never conducted.

local function crate(root, name, dep, body, test)
  fs.mkdir(root .. "/" .. name .. "/src")
  fs.mkdir(root .. "/" .. name .. "/proofs")
  fs.write(root .. "/" .. name .. "/Cargo.toml", table.concat({
    "[package]", 'name = "' .. name .. '"', 'version = "0.1.0"', 'edition = "2021"', "",
    "[dependencies]", dep and (dep .. ' = { path = "../' .. dep .. '" }') or "", "",
  }, "\n"))
  fs.write(root .. "/" .. name .. "/src/lib.rs", body .. "\n#[cfg(test)]\nmod tests {\n" .. test .. "\n}\n")
  fs.write(root .. "/" .. name .. "/proofs/" .. name .. "_test.lua", string.format([[
local cargo = require("prova.cargo")
local hold = os.getenv("PROVA_TEST_HOLD")
cargo.configure{ profile = "prova", run = { env = { PROVA_CARGO_MARK = "through" }, timeout = hold and "30m" or nil },
  hold = hold and { hold, "--" } }
prova.test("%s's cases pass", { locks = { prova.writes("cargo") } }, function(t) cargo.verify(t) end)
]], name))
end

--- c's second test stands in for a row behind the host's capacity helper (anemnez-swarm-testing's real-swarm slot),
--- by PROVA_SLOT_MODE: "busy" notes itself as the helper does (its executable and its test as nextest's argv names it,
--- on the conduct's PROVA_INFRA_FILE) and panics; "red" panics with the same words and no note; "noted-pass" notes and
--- passes. Unset, it passes, so every other row is unmoved.
local SLOT_TEST = [=[
#[test] fn takes_a_slot() {
    let mode = std::env::var("PROVA_SLOT_MODE").unwrap_or_default();
    let note = || {
        use std::io::Write as _;
        let exe = std::env::current_exe().unwrap();
        let exe = exe.file_name().unwrap().to_string_lossy().into_owned();
        let test = std::env::args().skip(1).find(|a| !a.starts_with("--")).unwrap_or_default();
        let path = std::env::var("PROVA_INFRA_FILE").expect("the conduct names its notes");
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
        writeln!(f, "{exe}	{test}	the slot was held by 99 elsewhere").unwrap();
    };
    match mode.as_str() {
        "busy" => { note(); panic!("infra: the slot was held"); }
        "red" => panic!("infra: the slot was held"),
        "noted-pass" => note(),
        _ => {}
    }
}
]=]

local workspace = prova.fixture("cargo-workspace", Scope.Test, function(ctx)
  local root = ctx:tempdir() .. "/ws"
  fs.mkdir(root .. "/data")
  fs.mkdir(root .. "/.config")
  fs.write(root .. "/data/x.txt", "x1")
  fs.write(root .. "/data/y.txt", "y1")
  fs.write(root .. "/Cargo.toml", '[workspace]\nmembers = ["a", "b", "c", "d"]\nresolver = "2"\n')
  fs.write(root .. "/.config/nextest.toml", '[profile.prova]\njunit = { path = "junit.xml" }\n')
  fs.write(root .. "/.gitignore", "target/\n.prova/\n")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n[modules]\nfrom = ["cargo"]\nreads = { "b" = ["data/y.txt"] }\n')
  crate(root, "c", nil, 'pub const X: &str = include_str!("../../data/x.txt");',
    '#[test] fn embeds() { assert!(super::X.starts_with("x")); }\n' .. SLOT_TEST)
  crate(root, "b", "c", "pub fn x() -> &'static str { c::X }",
    '#[test] fn reads() { let y = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../data/y.txt")).unwrap(); assert!(y.starts_with("y")); }')
  crate(root, "a", "b", "pub fn x() -> &'static str { b::x() }", "#[test] fn chains() { assert!(super::x().starts_with(\"x\")); }\n#[test] fn hears_the_conducts_env() { assert_eq!(std::env::var(\"PROVA_CARGO_MARK\").as_deref(), Ok(\"through\")); }")
  -- d is a workspace member with tests and NO proofs/: no module, so never this adapter's to conduct.
  crate(root, "d", nil, "pub fn d() {}", "#[test] fn not_a_module() {}")
  fs.remove_all(root .. "/d/proofs")
  shell.run({ "cargo", "generate-lockfile", "--offline" }, { cwd = root, check = true })
  shell.run({ "git", "init", "-q" }, { cwd = root, check = true })
  shell.run({ "git", "add", "-A" }, { cwd = root, check = true })
  return root
end)

local function run(root, args, env)
  -- PROVA_HORAI=0, as reuse.prova.lua's sandboxes say it: a wrapped build waits for one of the host's build slots, and on
  -- a full host eight runs of a four-crate toy spent this file's 1800 s waiting, 300 s each.
  local e = { PROVA_VAR_DIR = "", PROVA_HORAI = "0" }
  for k, v in pairs(env or {}) do e[k] = v end
  local r = shell.run(prova.bin .. " " .. (args or ""), {
    cwd = root, env = e, merge_stderr = true, idle_timeout = "600s",
  })
  local conducted, served = r.stdout:match("(%d+) module%(s%) conducted, (%d+) served")
  return r, tonumber(conducted), tonumber(served)
end

local function expect_run(t, root, label, conducted, served, args)
  local r, c, s = run(root, args)
  t:expect(r.code, label .. ":\n" .. r.stdout):equals(0)
  t:expect(string.format("%s conducted, %s served", c, s), label .. ":\n" .. r.stdout)
    :equals(string.format("%d conducted, %d served", conducted, served))
end

prova.test("a change conducts exactly the modules it can reach, and the rest are served", {
  requires = { "cargo", "cargo-nextest", "git" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "1800s",
}, function(t)
  local ws = t:use(workspace)
  expect_run(t, ws, "the first run conducts all three", 3, 0)
  expect_run(t, ws, "nothing changed: all three served", 0, 3)

  fs.write(ws .. "/a/src/lib.rs", fs.read(ws .. "/a/src/lib.rs") .. "\n// edited\n")
  expect_run(t, ws, "an edit to a, which nothing depends on: only a", 1, 2)

  fs.write(ws .. "/c/src/lib.rs", fs.read(ws .. "/c/src/lib.rs") .. "\n// edited\n")
  expect_run(t, ws, "an edit to c reaches b and a through their dependencies", 3, 0)

  fs.write(ws .. "/data/x.txt", "x2")
  expect_run(t, ws, "a file c embeds (only dep-info knows it) reaches all three", 3, 0)

  fs.write(ws .. "/data/y.txt", "y2")
  expect_run(t, ws, "a file only b's tests read reaches b alone", 1, 2)

  fs.mkdir(ws .. "/target/scratch")
  fs.write(ws .. "/target/scratch/noise.txt", "noise")
  expect_run(t, ws, "build output under target/ reaches nothing", 0, 3)

  expect_run(t, ws, "--uncached conducts everything (the audit)", 3, 0, "--uncached")
end)

--- A test program is built only for a module the run conducts: a workspace build of every member's tests is what made a
--- one-line change in a big workspace pay for every crate's test programs (16 min for one crate's edit, 6.5 of them
--- building test programs no stale module needed). `d` has tests and no proofs/, and nothing depends on it, so no run
--- here ever needs its test program, and a run that builds every member's would make one.
--- Whether cargo built `name`'s library test program in `build`: its fingerprint `test-lib-<name>`, which cargo writes
--- for every unit test program it builds, in either layout (`.fingerprint/<name>-<hash>/` or
--- `debug/build/<name>/<hash>/fingerprint/`).
local function test_program(build, name)
  return fs.glob(build, "**/test-lib-" .. name)[1]
end

prova.test("a run builds the test programs of the modules it conducts and no others", {
  requires = { "cargo", "cargo-nextest", "git" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "1800s",
}, function(t)
  local ws = t:use(workspace)
  -- Read where this checkout's runs build, as every run settles it, so the test programs are looked for there.
  local dirs = shell.run({ prova.bin, "dirs", "--json" }, { cwd = ws, env = { PROVA_HORAI = "0" }, check = true })
  local build = json.decode(dirs.stdout).build
  expect_run(t, ws, "the first run conducts all three", 3, 0)
  t:expect(test_program(build, "b"), "b was conducted, so its test program was built in " .. build):is_truthy()
  t:expect(test_program(build, "d"), "d is no module, so its test program is never built"):is_nil()
  fs.write(ws .. "/a/src/lib.rs", fs.read(ws .. "/a/src/lib.rs") .. "\n// edited\n")
  expect_run(t, ws, "an edit to a: only a", 1, 2)
  t:expect(test_program(build, "d"), "nor on a run that conducts only a"):is_nil()
end)

--- A cargo wrapper that rebuilds after nextest exits (Horai's post-check) prints its own output last.
--- A nextest whose build failed must still be said by nextest's own words: the excerpt ends at the
--- wrapper's fixed line, and the whole output is kept in a file the error names (E m/38080: substrate
--- sweep 1795664637094 kept 60 lines of the post-check's warnings and lost nextest's cause).
prova.test("a failed nextest build is said in its own words, never the wrapper's post-check", {
  requires = { "cargo", "cargo-nextest", "git", "sh" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "1800s",
}, function(t)
  local ws = t:use(workspace)
  local real = shell.run({ "sh", "-c", "command -v cargo" }, { check = true }).stdout:gsub("%s+$", "")
  local path = shell.run({ "sh", "-c", 'printf %s "$PATH"' }, { check = true }).stdout
  local shims = t:tempdir() .. "/shims"
  fs.mkdir(shims)
  fs.write(shims .. "/cargo", table.concat({
    "#!/bin/sh",
    '"' .. real .. '" "$@"; c=$?',
    'if [ "$1" = "nextest" ]; then',
    "  echo \"horai: post-check begins (nextest's own build failed, exit $c: its output is above)\" >&2",
    "  i=0; while [ $i -lt 80 ]; do echo \"warning: the post-check's rebuild, line $i\" >&2; i=$((i+1)); done",
    "fi",
    "exit $c",
  }, "\n") .. "\n")
  shell.run({ "chmod", "+x", shims .. "/cargo" }, { check = true })
  -- a's tests no longer build: nextest exits 101 and writes no junit.
  fs.write(ws .. "/a/src/lib.rs", fs.read(ws .. "/a/src/lib.rs")
    .. '\n#[cfg(test)]\nmod broken {\n#[test] fn words() { let _n: u32 = "words"; }\n}\n')
  local r = run(ws, "", { PATH = shims .. ":" .. path })
  t:expect(r.code, "red:\n" .. r.stdout):never():equals(0)
  local said = r.stdout:match("the last of nextest's own output.-$") or ""
  t:expect(said, "the error carries nextest's own excerpt:\n" .. r.stdout):never():equals("")
  t:expect(said, "nextest's own cause is in the excerpt:\n" .. r.stdout):contains("mismatched types")
  t:expect(said, "the wrapper's post-check is not"):never():contains("the post-check's rebuild, line 79")
  -- The file the error names, read from the error itself: prova keeps it under the build's own target
  -- dir, which is the workspace's target/ or a CARGO_TARGET_DIR the run inherits (a Horai sweep sets one),
  -- so the row asserts what was said and kept, never where the host happens to build.
  local kept = said:match("the whole run's is (.-)%):")
  t:expect(kept, "the error names the whole output:\n" .. said):never():is_nil()
  t:expect(kept:match("/prova%-cargo/pid%-[^/]+/nextest%-output%.log$"), "the named output is nextest's own log, in the run's "
    .. "own directory: " .. kept):never():is_nil()
  t:expect(fs.read(kept), "the whole output is kept, the post-check too"):contains("the post-check's rebuild, line 79")
end)

prova.test("a red module is conducted again and never served", {
  requires = { "cargo", "cargo-nextest", "git" },
  covers = "docs/plans/module-proofs.md#3-cache-the-conduct-never-the-proof",
  timeout = "1800s",
}, function(t)
  local ws = t:use(workspace)
  fs.write(ws .. "/data/y.txt", "not y")
  local r, c, s = run(ws)
  t:expect(r.code, "b's test reads y and fails:\n" .. r.stdout):never():equals(0)
  t:expect(string.format("%s/%s", c, s), "all three conducted on a fresh workspace"):equals("3/0")
  local again, c2 = run(ws)
  t:expect(again.code):never():equals(0)
  t:expect(c2, "the red module was not filed, so it conducts again"):gte(1)
end)

--- Herald builds under a CARGO_TARGET_DIR outside the tree, and nextest still writes its junit under
--- the WORKSPACE's target/nextest (its store is workspace-relative): the adapter finds it there
--- (2026-11-05, Substrate's pilot went red on "nextest exited 0 and wrote no junit").
prova.test("a build under a CARGO_TARGET_DIR elsewhere still finds nextest's junit", {
  requires = { "cargo", "cargo-nextest", "git" },
  covers = "docs/plans/module-proofs.md#3-cache-the-conduct-never-the-proof",
  timeout = "1800s",
}, function(t)
  local ws = t:use(workspace)
  local elsewhere = t:tempdir() .. "/build"
  local r, c = run(ws, "", { CARGO_TARGET_DIR = elsewhere })
  t:expect(r.code, "green with the build elsewhere:\n" .. r.stdout):equals(0)
  t:expect(c, "every module conducted"):equals(3)
end)

--- Two runs in one checkout never share a conduct's files (a withdrawn sweep's prova ran on beside the next one in its
--- slot, and both nextests wrote target/nextest/prova/junit.xml, one reading the other's torn file): each run's accounts
--- and nextest's junit are under its process's own directory, target/prova-cargo/pid-<pid>, and the workspace's own
--- nextest store, shared by every run, is never written. A sibling's directory is kept while its process runs and
--- removed once it is gone, judged by the process table.
prova.test("a run's conduct writes only under its own directory, never a junit another run in the checkout shares", {
  requires = { "cargo", "cargo-nextest", "git" },
  covers = "docs/plans/module-proofs.md#3-cache-the-conduct-never-the-proof",
  timeout = "1800s",
}, function(t)
  local ws = t:use(workspace)
  -- The workspace names a store of its own: the run's replaces it, so it is never written either.
  local cfg = fs.read(ws .. "/.config/nextest.toml")
  fs.write(ws .. "/.config/nextest.toml", cfg .. '\n[store] # the workspace own, commented\ndir = "shared-store"\n')
  local r, c = run(ws, "")
  t:expect(r.code, "green:\n" .. r.stdout):equals(0)
  t:expect(c, "every module conducted"):equals(3)
  t:expect(fs.exists(ws .. "/target/nextest/prova/junit.xml"), "nextest's default store is untouched"):equals(false)
  t:expect(fs.exists(ws .. "/shared-store/prova/junit.xml"), "the workspace's own store is untouched"):equals(false)
  -- Where the build's target is, as the run said it (prova may move an unregistered checkout's target off the tree).
  local target = r.stdout:match("holding the target dir's lease at (.-)/%.space%-lease") or (ws .. "/target")
  local base = target .. "/prova-cargo"
  local first = fs.glob(base, "pid-*")
  t:expect(#first, "one run, one directory: " .. table.concat(first, ", ")):equals(1)
  t:expect(fs.exists(first[1] .. "/nextest/prova/junit.xml"), "the run's junit is in its own directory"):equals(true)
  -- A sibling whose process is gone (the first run's, now ended, and one planted with a pid no process has), and one
  -- whose process still runs (this proof's own): the next run removes the two and keeps the live one.
  local mine = base .. "/pid-" .. prova.run_id:match("%-(%d+)$")
  fs.mkdir(mine)
  fs.mkdir(base .. "/pid-999999999")
  -- The other way to say the store, a dotted key at the top (before any table), is replaced as well.
  fs.write(ws .. "/.config/nextest.toml", 'store.dir = "dotted-store"\n' .. cfg)
  local r2 = run(ws, "--uncached")
  t:expect(r2.code, "green again:\n" .. r2.stdout):equals(0)
  t:expect(fs.exists(first[1]), "a gone run's directory is removed"):equals(false)
  t:expect(fs.exists(base .. "/pid-999999999"), "a planted gone pid's is removed"):equals(false)
  t:expect(fs.exists(mine), "a live process's is kept"):equals(true)
  t:expect(#fs.glob(base, "pid-*"), "the second run's and the live one's: " .. table.concat(fs.glob(base, "pid-*"), ", ")):equals(2)
  t:expect(fs.exists(ws .. "/dotted-store/prova/junit.xml"), "a dotted store is untouched too"):equals(false)
  -- The directories are listed before the process table is read (H): a run that begins between the two has no
  -- directory in the listing, so it can't lose one. A ps that makes a directory as the table is read stands for it.
  local bin = t:tempdir("ps")
  fs.write(bin .. "/ps", '#!/bin/sh\n/bin/ps "$@"\nmkdir -p "' .. base .. '/pid-999999998"\n')
  t:expect(shell.run({ "chmod", "+x", bin .. "/ps" }).code, "the ps is runnable"):equals(0)
  local r3 = run(ws, "--uncached", { PATH = bin .. ":" .. os.getenv("PATH") })
  t:expect(r3.code, "green a third time:\n" .. r3.stdout):equals(0)
  t:expect(fs.exists(base .. "/pid-999999998"), "a directory made after the listing is kept"):equals(true)
end)

--- A deputy that runs nextest itself (a product's proofs/ut/nextest.prova.lua) asks cargo.own_store for its argv and
--- junit, so its junit is in the run's own directory, never target/nextest/<profile>/junit.xml, which every run in the
--- checkout shares, so a run could read another's torn file there.
prova.test("a deputy's own nextest run writes its junit under the run's own directory, by cargo.own_store", {
  requires = { "cargo", "cargo-nextest", "git" },
  timeout = "1800s",
}, function(t)
  local ws = t:use(workspace)
  fs.write(ws .. "/proofs/own.prova.lua", [[
local cargo = require("prova.cargo")
prova.test("own store", function(t)
  -- --no-fail-fast: one of the workspace's tests asks for the env cargo.accounts' conduct sets, so this run is red, and
  -- with fail-fast how many others start before it ends is the host's core count (6 here, 5 on a 3-core runner).
  local argv, artifact =
    cargo.own_store({ "cargo", "nextest", "run", "--workspace", "--profile", "prova", "--no-fail-fast" })
  cargo.conduct(argv, { cwd = prova.root, merge_stderr = true, timeout = "600s" })
  t:expect(#prova.junit.load(artifact).cases, "its junit holds the workspace's six cases: " .. artifact):equals(6)
  prova.fs.write(prova.root .. "/artifact.txt", artifact)
  local refused = pcall(cargo.own_store, { "cargo", "nextest", "run", "--config-file", "x.toml" })
  t:expect(refused, "an argv with a --config-file of its own is refused"):equals(false)
  local _, again = cargo.own_store({ "cargo", "nextest", "run", "--workspace", "--profile", "prova" })
  t:expect(again ~= artifact, "the same argv again has its own directory: " .. again):equals(true)
  local _, by_env = cargo.own_store({ "cargo", "nextest", "run", "--workspace" }, { env = { NEXTEST_PROFILE = "prova" } })
  t:expect(by_env, "a profile in the conduct's env names the junit's directory"):contains("/prova/junit.xml")
end)
]])
  local r = run(ws, "proofs/own.prova.lua")
  t:expect(r.code, "green:\n" .. r.stdout):equals(0)
  local artifact = fs.exists(ws .. "/artifact.txt") and fs.read(ws .. "/artifact.txt") or ""
  -- Where the build's target is, as the run said it (prova may move an unregistered checkout's target off the tree).
  local target = r.stdout:match("holding the target dir's lease at (.-)/%.space%-lease") or (ws .. "/target")
  t:expect(artifact, "in the run's own directory"):contains(target .. "/prova-own/pid-")
  t:expect(fs.exists(target .. "/nextest/prova/junit.xml"), "nextest's default store is untouched"):equals(false)
end)

--- run_dir's removal, read where it is decided: the directories are listed before the process table is read, so a
--- process the table holds keeps its directory, and only one it no longer holds is gone (a run starting after the
--- listing has no directory in it, and so nothing to lose).
prova.test("a conduct's sibling is removed only when the table read after its listing no longer holds it", function(t)
  -- Through the subject (prova.bin), never the binary conducting this suite.
  local r = shell.run({ prova.bin, "eval", [[
    local cargo = require("prova.cargo")
    local listed = { "/t/prova-cargo/pid-10", "/t/prova-cargo/pid-20", "/t/prova-cargo/pid-30" }
    return table.concat(cargo.gone_siblings(listed, "  10\n  30\n  40\n"), ",") .. "|" .. #cargo.gone_siblings(listed, "")
  ]] })
  t:expect(r.code, r.stderr):equals(0)
  t:expect(r.stdout, "only the one the table no longer holds; an empty table, all three"):contains("/t/prova-cargo/pid-20|3")
end)

--- A workspace cargo cannot read offline (Herald gates `--offline`) fails each proof with cargo's own
--- words, never as "no workspace member's directory": a metadata failure leaves no members, and the
--- error must name why (E m/11537: substrate d06baf50 went red on the misleading one, its cause, a
--- dropped `[patch]`, only in the log's second line).
prova.test("a workspace cargo cannot read says cargo's error, never that a module is no member", {
  requires = { "cargo", "cargo-nextest", "git" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "600s",
}, function(t)
  local ws = t:use(workspace)
  -- A dependency the lock does not hold yet: `cargo metadata --locked` refuses the tree, while nextest
  -- (which may update the lock) still builds and runs it, as in the gate.
  fs.write(ws .. "/a/Cargo.toml", fs.read(ws .. "/a/Cargo.toml") .. 'd = { path = "../d" }\n')
  -- One run, as JSON (a second would find the lock nextest updated): its messages carry the words.
  local r = run(ws, "--format json")
  t:expect(r.code, "red:\n" .. r.stdout):never():equals(0)
  t:expect(r.stdout, "names cargo's failure"):contains("cargo metadata failed")
  -- Its first line is cargo's own error, so a classifier keyed on the first line reads it.
  t:expect(r.stdout, "cargo's error line first"):contains("prova.cargo: cargo metadata failed: error:")
  -- And typed, so a gate reads it as the environment's (prova.infra; E m/11669, D m/11771).
  t:expect(r.stdout, "the failure's cause is infra, by value"):contains('"cause":"infra"')
  t:expect(r.stdout, "never the misleading member error"):never():contains("is no workspace member's directory")
end)

--- A workspace whose lock names a git dependency on a local repository its run's cargo has never fetched: the lock is
--- made under one CARGO_HOME, and the run reads under an empty one, as a host's is before its first sweep of a new lock.
--- Answers the workspace, the upstream repository, and the empty CARGO_HOME.
local function unfetched(t)
  local ws = t:use(workspace)
  local up = ws .. "/../upstream"
  fs.mkdir(up .. "/src")
  fs.write(up .. "/Cargo.toml", '[package]\nname = "up"\nversion = "0.1.0"\nedition = "2021"\n')
  fs.write(up .. "/src/lib.rs", "pub fn up() {}\n")
  for _, argv in ipairs({ { "git", "init", "-q" }, { "git", "add", "-A" },
      { "git", "-c", "user.name=p", "-c", "user.email=p@example.invalid", "commit", "-qm", "up" } }) do
    shell.run(argv, { cwd = up, check = true })
  end
  fs.write(ws .. "/c/Cargo.toml", fs.read(ws .. "/c/Cargo.toml") .. 'up = { git = "file://' .. up .. '" }\n')
  local made, empty = ws .. "/../cargo-made", ws .. "/../cargo-empty"
  fs.mkdir(made)
  fs.mkdir(empty)
  shell.run({ "cargo", "generate-lockfile" }, { cwd = ws, check = true, env = { CARGO_HOME = made } })
  shell.run({ "git", "add", "-A" }, { cwd = ws, check = true })
  local offline = shell.run({ "cargo", "metadata", "--format-version", "1", "--locked", "--offline" },
    { cwd = ws, env = { CARGO_HOME = empty } })
  t:expect(offline.code, "the empty home can't read it offline, as the sweep's host couldn't"):never():equals(0)
  return ws, up, empty
end

--- A host whose cargo has never fetched what the lock names (a crate version, a git checkout) can't read the graph
--- offline. That is no fault of the change, nor of the host: cargo fetches once, bounded, and the graph reads offline
--- again. The dependency is a git one on a local repository, so the fetch reaches no network.
prova.test("a lock naming what this host's cargo never fetched is fetched once, and the graph reads", {
  requires = { "cargo", "cargo-nextest", "git" },
  covers = "docs/plans/module-proofs.md#honesty-rules-beside-phase-2s",
  timeout = "600s",
}, function(t)
  local ws, _, empty = unfetched(t)
  local r = run(ws, "--format json", { CARGO_HOME = empty })
  t:expect(r.code, "fetched once, the graph reads and the run is green:\n" .. r.stdout):equals(0)
  t:expect(r.stdout, "never the graph's failure"):never():contains("cargo metadata failed")
end)

--- When that fetch fails too (a host with no network, a source gone), the run says the fetch's own words beside the
--- offline read's, so a red names what the host couldn't reach, never only the registry the offline read blamed.
prova.test("a fetch that fails too is said in its own words beside the offline read's", {
  requires = { "cargo", "cargo-nextest", "git" },
  covers = "docs/plans/module-proofs.md#honesty-rules-beside-phase-2s",
  timeout = "600s",
}, function(t)
  local ws, up, empty = unfetched(t)
  shell.run({ "rm", "-rf", up }, { check = true })
  local r = run(ws, "--format json", { CARGO_HOME = empty })
  t:expect(r.code, "the graph can't be read:\n" .. r.stdout):never():equals(0)
  t:expect(r.stdout, "the offline read's failure first"):contains("cargo metadata failed")
  t:expect(r.stdout, "and the fetch's own"):contains("cargo fetch --locked failed")
end)

--- A conduct that writes no junit because the host interrupted a call (ld's "errno=4 (Interrupted system call)" on a
--- build volume, cargo's own getcwd) is the host's, said as infra kind "host", so a gate asks again rather than
--- bouncing the change (ergon:E/prova-eintr-fixture-infra, L m/44686's packaging twin). Any other no-junit exit, a
--- real link error or a crate cargo can't find, stays red. A stand-in `cargo` speaks for `nextest` alone and hands
--- every other call to the real one.
for _, case in ipairs({
  { case = "ld's EINTR is infra, kind host", says = "ld: multiple errors: file cannot be open()ed, errno=4 (Interrupted system call)", infra = true },
  { case = "a real link error stays red", says = "Undefined symbols for architecture arm64", infra = false },
  { case = "a crate cargo can't find stays red", says = "error[E0463]: can't find crate for `x`", infra = false },
}) do
prova.test("a no-junit conduct is infra only on the host's own words: " .. case.case, {
  requires = { "cargo", "cargo-nextest", "git" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "600s",
}, function(t)
  local ws = t:use(workspace)
  local bin = t:tempdir() .. "/bin"
  fs.mkdir(bin)
  local real = shell.run({ "sh", "-c", "command -v cargo" }).stdout:gsub("%s+$", "")
  fs.write(bin .. "/cargo", string.format(
    '#!/bin/sh\nif [ "$1" = nextest ]; then echo %q >&2; exit 101; fi\nexec %q "$@"\n', case.says, real))
  shell.run({ "chmod", "+x", bin .. "/cargo" })
  local r = run(ws, "--format json", { PATH = bin .. ":" .. os.getenv("PATH") })
  t:expect(r.code, "red either way:\n" .. r.stdout):never():equals(0)
  if case.infra then
    t:expect(r.stdout, "the cause is infra, by value"):contains('"cause":"infra"')
    t:expect(r.stdout, "of kind host"):contains('"host"')
    -- Every proof reading the run-wide account fails as infra, the first and each memoized replay alike.
    local _, infra = r.stdout:gsub('"cause":"infra"', "")
    t:expect(infra, "each of the workspace's three module proofs is infra:\n" .. r.stdout):gte(3)
  else
    t:expect(r.stdout, "never infra"):never():contains('"cause":"infra"')
  end
end)
end

--- A proof's own build (cargo.build, the boot surface a rendered project's lib.build calls) fails as infra kind "host"
--- only on the host's own words, as a conduct does, through the one reader (cargo.host_fault): a process out of file
--- descriptors or an interrupted call. A real compile error stays red, even beside a build budget's "retry later" line
--- (printed while the build goes on), and a build that passes passes (ergon:E/prova-build-host-faults-infra: stoa
--- f312ba7c01da read sccache's EMFILE as red, its build a hand-rolled copy that read no sign). A stand-in `cargo` answers for itself, so no toolchain runs.
for _, case in ipairs({
  { case = "sccache's EMFILE is infra", says = "sccache: caused by: Too many open files (os error 24)", code = 101, infra = true },
  { case = "a budget's line beside a compile error stays red", says = "refused /v/build: overcommitted: 4107.9 GB reserved over a budget of 4000.6 GB (not now: retry later)\nerror[E0308]: mismatched types", code = 101, infra = false },
  { case = "an interrupted call is infra", says = "failed to determine current working directory: Interrupted system call", code = 101, infra = true },
  { case = "a compile error stays red", says = "error[E0308]: mismatched types", code = 101, infra = false },
  { case = "a build that passes passes", says = "Finished `dev` profile", code = 0, infra = false },
}) do
prova.test("a proof's build is infra only on the host's own words: " .. case.case, {
  requires = { "git" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "120s",
}, function(t)
  local root = t:tempdir() .. "/built"
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/build_test.lua",
    'local cargo = require("prova.cargo")\nprova.test("it builds", function(t) cargo.build() end)\n')
  shell.run({ "git", "init", "-q" }, { cwd = root, check = true })
  local bin = t:tempdir() .. "/bin"
  fs.mkdir(bin)
  fs.write(bin .. "/cargo", string.format('#!/bin/sh\nif [ "$1" = build ]; then echo %q >&2; exit %d; fi\nexit 0\n',
    case.says, case.code))
  shell.run({ "chmod", "+x", bin .. "/cargo" })
  local r = run(root, "--format json", { PATH = bin .. ":" .. os.getenv("PATH") })
  if case.code == 0 then
    t:expect(r.code, "passes:\n" .. r.stdout):equals(0)
    return
  end
  t:expect(r.code, "fails either way:\n" .. r.stdout):never():equals(0)
  if case.infra then
    t:expect(r.stdout, "the cause is infra, by value"):contains('"cause":"infra"')
    t:expect(r.stdout, "of kind host"):contains('"host"')
  else
    t:expect(r.stdout, "never infra"):never():contains('"cause":"infra"')
    t:expect(r.stdout, "names cargo's own error"):contains("mismatched types")
  end
end)
end

--- A row that never got the host's capacity slot is infra by type (ergon:E/capacity-wait-is-typed-infra): the shared
--- helper notes the case on the conduct's own PROVA_INFRA_FILE, and the conduct reads that failed case as infra, kind
--- never-ran, so a gate holds the run rather than bouncing the change. A red with the same words and no note stays red
--- (a row never excuses itself by its wording), and a noted case that passed is a pass. Seen red with junit.capacity
--- taken out of the conduct.
for _, case in ipairs({
  { mode = "busy", case = "a noted failure is infra, never red", code = "red", infra = true },
  { mode = "red", case = "the same words with no note stay red", code = "red", infra = false },
  { mode = "noted-pass", case = "a noted case that passed is a pass", code = 0, infra = false },
}) do
prova.test("a row that never had its capacity slot: " .. case.case, {
  requires = { "cargo", "cargo-nextest", "git" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "1800s",
}, function(t)
  local ws = t:use(workspace)
  local r = run(ws, "--format json", { PROVA_SLOT_MODE = case.mode })
  if case.code == 0 then
    t:expect(r.code, r.stdout):equals(0)
  else
    t:expect(r.code, "not green:\n" .. r.stdout):never():equals(0)
  end
  if case.infra then
    t:expect(r.stdout, "the cause is infra, by type"):contains('"cause":"infra"')
    t:expect(r.stdout, "of kind never-ran"):contains("never-ran")
    t:expect(r.stdout, "with the helper's why"):contains("capacity wait: the slot was held by 99 elsewhere")
    t:expect(r.stdout, "and no red beside it"):never():contains("deputed failures")
  else
    t:expect(r.stdout, "never infra"):never():contains('"cause":"infra"')
  end
end)
end

--- A repo's own conduct, as the house archetype renders proofs/ut/nextest.prova.lua (ergon:E/capacity-notes-run-scoped):
--- `shell.run{ "cargo", "nextest", "run", … }` by hand and `junit.verify`, never prova.cargo. Every `cargo nextest run`
--- a run spawns is handed the run's own PROVA_INFRA_FILE, and `junit.load` reads it, so the same noted row is infra
--- here too. Seen red with the file not handed by shell.run (the row's note has nowhere to go: a plain red).
local HAND_ROLLED = [=[
local deputy = prova.fixture("nextest-junit", Scope.File, function()
  local artifact = prova.root .. "/target/nextest/prova/junit.xml"
  fs.remove_all(artifact)
  shell.run({ "cargo", "nextest", "run", "--workspace", "--profile", "prova" }, { cwd = prova.root, merge_stderr = true })
  return artifact
end)
prova.test("the unit-test account holds", { locks = { prova.writes("cargo") } }, function(t)
  junit.verify(t, { results = t:use(deputy) })
end)
prova.test("claim a slot is taken", { locks = { prova.writes("cargo") } }, function(t)
  junit.claim(t, t:use(deputy), { "tests::takes_a_slot" })
end)
]=]

local hand_rolled = prova.fixture("hand-rolled-conduct", Scope.Test, function(ctx)
  local root = ctx:tempdir() .. "/hand"
  for _, d in ipairs({ "/src", "/proofs", "/.config" }) do fs.mkdir(root .. d) end
  fs.write(root .. "/Cargo.toml", '[package]\nname = "hand"\nversion = "0.1.0"\nedition = "2021"\n')
  fs.write(root .. "/src/lib.rs", "#[cfg(test)]\nmod tests {\n" .. SLOT_TEST .. "\n}\n")
  fs.write(root .. "/.config/nextest.toml", '[profile.prova]\njunit = { path = "junit.xml" }\n')
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/ut_test.lua", HAND_ROLLED)
  shell.run({ "cargo", "generate-lockfile", "--offline" }, { cwd = root, check = true })
  return root
end)

for _, case in ipairs({
  { mode = "busy", case = "a noted failure is infra, never red", infra = true },
  { mode = "red", case = "the same words with no note stay red", infra = false },
}) do
prova.test("a repo's own nextest conduct, a row that never had its capacity slot: " .. case.case, {
  requires = { "cargo", "cargo-nextest" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "1800s",
}, function(t)
  local r = run(t:use(hand_rolled), "--format json", { PROVA_SLOT_MODE = case.mode })
  t:expect(r.code, "not green:\n" .. r.stdout):never():equals(0)
  if case.infra then
    t:expect(r.stdout, "the cause is infra, by type"):contains('"cause":"infra"')
    t:expect(r.stdout, "with the helper's why"):contains("capacity wait: the slot was held by 99 elsewhere")
    t:expect(r.stdout, "and no red beside it"):never():contains("deputed failures")
    -- D's ruling on ergon:E/infra-reaches-claim-rows: the claim that case discharges is infra by the case's own
    -- outcome, never a red that bounces the gate. Seen red with junit.claim reading infra as not passed.
    t:expect(r.stdout, "the claim says its case never ran"):contains("junit.claim: 1 case(s) discharging this claim never ran")
    t:expect(r.stdout, "and is no red"):never():contains("the count not passed")
  else
    t:expect(r.stdout, "never infra"):never():contains('"cause":"infra"')
    t:expect(r.stdout, "the claim is red, naming its case"):contains("tests::takes_a_slot")
    t:expect(r.stdout, "by the claim's own count"):contains("the count not passed")
  end
end)
end

--- A conduct held under a host's capacity hold (cargo.configure's `hold`, an argv prefix; ergon:E/real-swarm-slot-per-leg)
--- builds first, unheld, so the hold covers the run phase alone: the stand-in hold logs each argv it is handed and
--- runs it, and is handed exactly one, the run, never the `--no-run` build. A hold that exits 75 (EX_TEMPFAIL) with no
--- junit had no capacity: every module proof is infra kind host, never the change's red. The hold is handed the
--- conduct's wall bound in seconds (PROVA_CONDUCT_TIMEOUT_SECS), so its own wait can end inside it.
for _, case in ipairs({
  { case = "a hold covers the run phase alone", busy = false },
  { case = "a hold with no capacity is infra, kind host", busy = true },
}) do
prova.test("prova.cargo's hold: " .. case.case, {
  requires = { "cargo", "cargo-nextest", "git", "sh" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "900s",
}, function(t)
  local ws = t:use(workspace)
  local dir = t:tempdir()
  local hold, log = dir .. "/hold", dir .. "/held.log"
  fs.write(hold, string.format('#!/bin/sh\necho "bound=$PROVA_CONDUCT_TIMEOUT_SECS $*" >> %q\n%s\n[ "$1" = -- ] && shift\nexec "$@"\n', log,
    case.busy and "echo 'infra: no slot came free' >&2; exit 75" or ":"))
  shell.run({ "chmod", "+x", hold }, { check = true })
  local r = run(ws, "--format json", { PROVA_TEST_HOLD = hold })
  local held = fs.exists(log) and fs.read(log) or ""
  local _, runs = held:gsub("\n", "")
  t:expect(runs, "the hold is handed one command, the run:\n" .. held .. "\n--- the run:\n" .. r.stdout):equals(1)
  t:expect(held, "the run, held"):contains("nextest run")
  t:expect(held, "never the build"):never():contains("--no-run")
  t:expect(held, "handed the conduct's wall bound, so its wait ends inside it"):contains("bound=1800 ")
  if case.busy then
    t:expect(r.code, "red, as infra:\n" .. r.stdout):never():equals(0)
    t:expect(r.stdout, "the cause is infra, by value"):contains('"cause":"infra"')
    t:expect(r.stdout, "of kind host"):contains('"host"')
    local _, infra = r.stdout:gsub('"cause":"infra"', "")
    t:expect(infra, "each of the workspace's three module proofs is infra:\n" .. r.stdout):gte(3)
  else
    t:expect(r.code, "the held run passes:\n" .. r.stdout):equals(0)
  end
end)
end

--- A repo's own nextest leg, held (ergon:E/real-swarm-slot-per-leg): every swarm consumer conducts nextest by hand
--- (the archetype's proofs/ut/nextest.prova.lua), never through prova.cargo's verify, so the held conduct is offered as
--- `cargo.conduct(argv, opts)`, prova.cargo's own one implementation, called in place of `shell.run`. The stand-in hold
--- logs what it is handed: the run alone, never the `--no-run` build, with the leg's wall bound. A hold that exits 75
--- had no capacity: the leg is infra kind host, never the change's red. Seen red with the leg's shell.run left in place
--- (the hold handed nothing).
local HAND_HELD = [=[
local cargo = require("prova.cargo")
cargo.configure{ hold = { os.getenv("PROVA_TEST_HOLD"), "--" } }
local deputy = prova.fixture("nextest-junit", Scope.File, function()
  local artifact = prova.root .. "/target/nextest/prova/junit.xml"
  fs.remove_all(artifact)
  cargo.conduct({ "cargo", "nextest", "run", "--workspace", "--profile", "prova" },
    { cwd = prova.root, merge_stderr = true, timeout = "1200s" }, { artifact = artifact })
  return artifact
end)
prova.test("the unit-test account holds", { locks = { prova.writes("cargo") } }, function(t)
  junit.verify(t, { results = t:use(deputy) })
end)
]=]

for _, case in ipairs({
  { case = "the leg's run is held, never its build", busy = false },
  { case = "a hold with no capacity is infra, kind host", busy = true },
}) do
prova.test("a repo's own nextest leg through cargo.conduct: " .. case.case, {
  requires = { "cargo", "cargo-nextest", "sh" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "900s",
}, function(t)
  local root = t:use(hand_rolled)
  fs.write(root .. "/proofs/ut_test.lua", HAND_HELD)
  local dir = t:tempdir()
  local hold, log = dir .. "/hold", dir .. "/held.log"
  fs.write(hold, string.format('#!/bin/sh\necho "bound=$PROVA_CONDUCT_TIMEOUT_SECS $*" >> %q\n%s\n[ "$1" = -- ] && shift\nexec "$@"\n', log,
    case.busy and "echo 'infra: no slot came free' >&2; exit 75" or ":"))
  shell.run({ "chmod", "+x", hold }, { check = true })
  local r = run(root, "--format json", { PROVA_TEST_HOLD = hold })
  local held = fs.exists(log) and fs.read(log) or ""
  local _, runs = held:gsub("\n", "")
  t:expect(runs, "the hold is handed one command, the run:\n" .. held .. "\n--- the run:\n" .. r.stdout):equals(1)
  t:expect(held, "the run, held"):contains("nextest run")
  t:expect(held, "never the build"):never():contains("--no-run")
  t:expect(held, "handed the leg's wall bound"):contains("bound=1200 ")
  if case.busy then
    t:expect(r.code, "not green:\n" .. r.stdout):never():equals(0)
    t:expect(r.stdout, "the cause is infra, by value"):contains('"cause":"infra"')
    t:expect(r.stdout, "of kind host"):contains('"host"')
    t:expect(r.stdout, "never red"):never():contains("deputed failures")
  else
    t:expect(r.code, "the held leg passes:\n" .. r.stdout):equals(0)
  end
end)
end

--- A held leg's two phases are bounded apart, so the leg's whole is their sum (H's should phases-sum-to-the-ceiling,
--- ergon:E/conduct-build-bound): the unheld `--no-run` build by `extra.build_timeout`, the held run by `opts.timeout`.
--- A stand-in cargo sleeps on its build, into a target of the row's own. Past the build's bound the conduct ends, and
--- the hold is never handed the run. On a cold target the overrun is the host's, infra kind host (L's should
--- cold-build-is-the-hosts); on a warm one it is the change's, red for its author, never infra, or a slow build would be
--- gated as infra forever (D's must warm-overrun-is-the-changes). Warm is read by value: a build finished in this target
--- under this rustc and Cargo.lock (D m/76197), so a dependency bump reads cold. Each row reaches warm the reader's
--- way, by a first conduct that finishes. Seen red with every overrun read as infra, and with a bare mark.
--- Warm is also per build shape, and judged against the host (ergon:E/conduct-warm-overrun-reads-load, herald
--- 42994d2701fd): a build whose argv this target never finished reads cold; and a warm overrun is the change's only when
--- its bound is far past what the shape last took there, on a host with room. The leg is handed the host's load by
--- value (cargo.configure's host_load), so no row reads the machine it runs on. Seen red on a mark shared by every
--- shape, and on an overrun judged without its history or the host's load.
local BOUNDED_BUILD = [=[
local cargo = require("prova.cargo")
local load = os.getenv("PROVA_TEST_LOAD")
cargo.configure{ hold = { os.getenv("PROVA_TEST_HOLD"), "--" }, host_load = load and function()
  local l, n = load:match("^([%d%.]+)/(%d+)$")
  return tonumber(l), tonumber(n)
end or false }
prova.test("the leg", function(t)
  local argv = { os.getenv("PROVA_TEST_STUB"), "nextest", "run" }
  if (os.getenv("PROVA_TEST_ARGS") or "") ~= "" then argv[#argv + 1] = os.getenv("PROVA_TEST_ARGS") end
  local r = cargo.conduct(argv,
    { timeout = "60s", env = { CARGO_TARGET_DIR = os.getenv("PROVA_TEST_TARGET") } },
    { build_timeout = os.getenv("PROVA_TEST_BUILD_TIMEOUT") })
  t:expect(r.code, "the held run"):equals(0)
end)
]=]

for _, case in ipairs({
  { case = "a cold build past its own bound is the host's, infra, and nothing is held", first = false, verdict = "infra" },
  -- The first build is slowed to ~1s and the bound is 6s: far (3×) even when a loaded host slows the first conduct,
  -- where a 2s bound read a ~0.7s first build as "near" and called the overrun the host's.
  { case = "a warm build past its own bound is the change's, red, never infra", first = true, first_sleep = 1,
    bound = "6s", verdict = "red" },
  { case = "a Cargo.lock moved since the target's last build reads cold, the host's", first = true, moved = true,
    verdict = "infra" },
  { case = "a build inside its own bound goes on to the held run", first = false, verdict = "pass" },
  { case = "a build of a shape the target never finished (a feature added) reads cold, the host's", first = true,
    args = "--features=more", verdict = "infra", said = "cold for this build" },
  { case = "a warm build past a bound near what its shape last took is the host's running slow", first = true,
    first_sleep = 1, verdict = "infra", said = "the host is running slow" },
  -- The load rows' bound is 15s, far (3×) from any first build under 5s, so a loaded host's slow first conduct can't
  -- make the bound "near" and say "running slow" before the load is read (a 2s bound did, at a 0.8s first build).
  { case = "a warm build past its bound on an over-committed host is the host's", first = true, load = "32/8",
    bound = "15s", verdict = "infra", said = "the host is over-committed" },
  { case = "a warm build past its bound with the host's load unread is the host's", first = true, load = "",
    bound = "15s", verdict = "infra", said = "load could not be read" },
}) do
prova.test("cargo.conduct's build bound: " .. case.case, {
  requires = { "sh", "rustc" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "120s",
}, function(t)
  local root = t:tempdir() .. "/leg"
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/Cargo.lock", "# version = 3\n")
  fs.write(root .. "/proofs/ut_test.lua", BOUNDED_BUILD)
  local dir = t:tempdir()
  local stub, hold, log, target = dir .. "/cargo", dir .. "/hold", dir .. "/held.log", dir .. "/target"
  fs.mkdir(target)
  fs.write(stub, '#!/bin/sh\nfor a in "$@"; do [ "$a" = --no-run ] && { sleep "$PROVA_TEST_SLEEP"; exit 0; }; done\nexit 0\n')
  fs.write(hold, string.format('#!/bin/sh\necho "bound=$PROVA_CONDUCT_TIMEOUT_SECS $*" >> %q\n[ "$1" = -- ] && shift\nexec "$@"\n', log))
  shell.run({ "chmod", "+x", stub, hold }, { check = true })
  local function conduct(sleep, bound, args)
    fs.remove_all(log)
    -- A host with room unless the case says otherwise; "" is a host whose load can't be read.
    local load = case.load == nil and "1/8" or case.load == "" and "unread" or case.load
    return run(root, "--format json", { PROVA_TEST_HOLD = hold, PROVA_TEST_STUB = stub, PROVA_TEST_TARGET = target,
      PROVA_TEST_SLEEP = tostring(sleep), PROVA_TEST_BUILD_TIMEOUT = bound, PROVA_TEST_ARGS = args or "",
      PROVA_TEST_LOAD = load })
  end
  if case.first then
    local first = conduct(case.first_sleep or 0, "30s")
    t:expect(first.code, "the first conduct finishes, so its target is warm:\n" .. first.stdout):equals(0)
  end
  if case.moved then
    fs.write(root .. "/Cargo.lock", "# version = 3\n# a dependency moved\n")
  end
  local bound = case.bound or "2s"
  local r = case.verdict == "pass" and conduct(0, "30s") or conduct(20, bound, case.args)
  local held = fs.exists(log) and fs.read(log) or ""
  if case.verdict == "pass" then
    t:expect(r.code, "the held leg passes:\n" .. r.stdout):equals(0)
    t:expect(held, "the run is held, with the leg's bound"):contains("bound=60 ")
    return
  end
  t:expect(r.code, "not green:\n" .. r.stdout):never():equals(0)
  t:expect(r.stdout, "said as the conduct's build, with its bound"):contains("outran its build_timeout " .. bound)
  t:expect(held, "the hold is never handed the run"):equals("")
  if case.verdict == "infra" then
    t:expect(r.stdout, "the cause is infra, by value"):contains('"cause":"infra"')
    t:expect(r.stdout, "of kind host"):contains('"host"')
    if case.said then t:expect(r.stdout, "said by its cause"):contains(case.said) end
  else
    t:expect(r.stdout, "the author's red, never infra"):never():contains('"cause":"infra"')
    t:expect(r.stdout, "said as the change's slow build"):contains("on a warm target")
  end
end)
end

--- A program the build just made runs once before any test starts it (cargo.configure's `first_run`): macOS examines an
--- unsigned program the first time it runs, for 16 to 19 s where it was seen, and two tests starting a server met that
--- inside their own 20 s bound. The stand-in cargo builds a program that is slow only on its first run, and its run
--- phase is the test: it fails when it is the one to meet that first run. Seen red with no first run, with one taken
--- under the hold, and with a refusal to start read as the change's.
local FIRST_RUN = [=[
local cargo = require("prova.cargo")
local e = os.getenv
local first = e("PROVA_TEST_FIRST")
cargo.configure{
  hold = e("PROVA_TEST_HOLD") ~= "" and { e("PROVA_TEST_HOLD"), "--" } or {},
  first_run = first == "argv" and { { "demod", "help" } } or first ~= "" and { first } or {},
  first_run_within = e("PROVA_TEST_WITHIN"),
}
prova.test("the leg", function(t)
  local r = cargo.conduct({ e("PROVA_TEST_STUB"), "nextest", "run", "--profile", "ci", e("PROVA_TEST_ARG") },
    { timeout = "60s", env = { CARGO_TARGET_DIR = e("PROVA_TEST_TARGET") } })
  t:expect(r.code, "the run: " .. r.stdout):equals(0)
end)
]=]

for _, case in ipairs({
  { case = "it has run before the tests, and outside the hold", first = "demod",
    log = "build\ndemod --version\nheld\ntest\n" },
  { case = "with no hold too", first = "demod", unheld = true, log = "build\ndemod --version\ntest\n" },
  { case = "by its own argv", first = "argv", log = "build\ndemod help\nheld\ntest\n" },
  { case = "from the directory of the run's own cargo profile", first = "demod", arg = "--release", dir = "release",
    log = "build\ndemod --version\nheld\ntest\n" },
  { case = "one that refuses the argument has still run", first = "demod", exits = 2,
    log = "build\ndemod --version\nheld\ntest\n" },
  { case = "with none named, the tests meet the first run", first = "", red = "the first run was the test's" },
  { case = "one the host won't start in time is the host's, and no test runs", first = "demod", within = "1s", slow = 30,
    red = "hadn't let demod start and finish within 1s", infra = true, log = "build\ndemod --version\n" },
  { case = "a name the build didn't make is refused", first = "other", red = "first_run names other", log = "build\n" },
}) do
prova.test("a freshly built program's first run: " .. case.case, {
  requires = { "sh" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "120s",
}, function(t)
  local root = t:tempdir() .. "/leg"
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/ut_test.lua", FIRST_RUN)
  local dir = t:tempdir()
  local stub, hold, log, target = dir .. "/cargo", dir .. "/hold", dir .. "/order.log", dir .. "/target"
  local out = target .. "/" .. (case.dir or "debug")
  fs.mkdir(out)
  -- The stand-in cargo answers nextest alone: prova asks it for `metadata` too, which is no build and no run.
  -- Logs its start, then is slow once: `$0.ran` says the first run is over.
  fs.write(dir .. "/demod", string.format('#!/bin/sh\necho "demod $*" >> %q\n[ -f "$0.ran" ] || { sleep %d; : > "$0.ran"; }\nexit %d\n',
    log, case.slow or 0, case.exits or 0))
  fs.write(stub, string.format('#!/bin/sh\n[ "$1" = nextest ] || exit 0\nfor a in "$@"; do [ "$a" = --no-run ] && { echo build >> %q; cp %q %q; exit 0; }; done\n'
    .. 'echo test >> %q\n[ -f %q ] || { echo "the first run was the test\'s"; exit 1; }\n',
    log, dir .. "/demod", out .. "/demod", log, out .. "/demod.ran"))
  fs.write(hold, string.format('#!/bin/sh\necho held >> %q\n[ "$1" = -- ] && shift\nexec "$@"\n', log))
  shell.run({ "chmod", "+x", stub, hold, dir .. "/demod" }, { check = true })
  local r = run(root, "--format json", { PROVA_TEST_HOLD = case.unheld and "" or hold, PROVA_TEST_STUB = stub,
    PROVA_TEST_TARGET = target, PROVA_TEST_FIRST = case.first, PROVA_TEST_WITHIN = case.within or "30s",
    PROVA_TEST_ARG = case.arg or "--workspace" })
  t:expect(r.code == 0, "green only with nothing to say:\n" .. r.stdout):equals(case.red == nil)
  if case.red then t:expect(r.stdout, "said by its cause"):contains(case.red) end
  t:expect(r.stdout:find('"cause":"infra"', 1, true) ~= nil, "infra only when the host is the cause"):equals(case.infra == true)
  if case.log then t:expect(fs.read(log), "in this order, each once"):equals(case.log) end
end)
end

-- A proof that starts a built program itself builds through cargo.build, which readies it the same way.
prova.test("a freshly built program's first run: cargo.build takes it too", { requires = { "sh" }, timeout = "120s" }, function(t)
  local root, bin = t:tempdir("leg"), t:tempdir("bin")
  local log = bin .. "/order.log"
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/boot_test.lua", [=[
local cargo = require("prova.cargo")
cargo.configure{ first_run = { "demod" } }
prova.test("the boot", function(t) t:expect(cargo.build().code):equals(0) end)
]=])
  fs.write(bin .. "/demod", string.format('#!/bin/sh\necho "demod $*" >> %q\n', log))
  fs.write(bin .. "/cargo", string.format('#!/bin/sh\n[ "$1" = build ] || exit 0\necho build >> %q\n'
    .. 'd="${CARGO_TARGET_DIR:-target}/debug"\nmkdir -p "$d" && cp %q "$d/demod"\n', log, bin .. "/demod"))
  shell.run({ "chmod", "+x", bin .. "/cargo", bin .. "/demod" }, { check = true })
  local r = run(root, "", { PATH = bin .. ":" .. os.getenv("PATH"), CARGO_TARGET_DIR = root .. "/target" })
  t:expect(r.code, "the boot passes:\n" .. r.stdout):equals(0)
  t:expect(fs.read(log), "built, then run once"):equals("build\ndemod --version\n")
end)

prova.test("cargo.configure refuses a first_run that names no program", function(t)
  for said, body in pairs({
    ["entry 1 is neither"] = "first_run = { 3 }",
    ["first_run is a list"] = 'first_run = "demod"',
    ["first_run_within is a bound"] = 'first_run_within = "soon"',
  }) do
    local r = shell.run({ prova.bin, "eval", 'require("prova.cargo").configure{ ' .. body .. " }" })
    t:expect(r.code, body .. " is refused"):never():equals(0)
    t:expect(r.stderr .. r.stdout, body):contains(said)
  end
end)

--- A per-call hold (J m/80178, G's should no-swarm-no-slot): `extra.hold` is this call's hold in place of the configured
--- one, `{}` for none. In a file whose deputy is held, a leg that runs no swarm holds nothing, since slots are the gate's
--- bottleneck. A stand-in cargo answers both phases; the configured hold and another each log what they're handed.
--- Seen red with conduct reading only the configured hold.
local PER_CALL = [=[
local cargo = require("prova.cargo")
cargo.configure{ hold = { os.getenv("PROVA_TEST_HOLD"), "--" } }
prova.test("the leg", function(t)
  local over, extra = os.getenv("PROVA_TEST_OVER"), {}
  if over == "none" then
    extra.hold = {}
  elseif over == "other" then
    extra.hold = { os.getenv("PROVA_TEST_OTHER"), "--" }
  end
  local r = cargo.conduct({ os.getenv("PROVA_TEST_STUB"), "nextest", "run" }, { timeout = "60s" }, extra)
  t:expect(r.code, "the leg ran"):equals(0)
end)
]=]

for _, case in ipairs({
  { case = "no extra.hold is the configured one", over = "", configured = 1, other = 0 },
  { case = "extra.hold = {} holds nothing, and keeps the build phase", over = "none", configured = 0, other = 0 },
  { case = "another extra.hold is this call's alone", over = "other", configured = 0, other = 1 },
}) do
prova.test("cargo.conduct's per-call hold: " .. case.case, {
  requires = { "sh" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "120s",
}, function(t)
  local root = t:tempdir() .. "/leg"
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/ut_test.lua", PER_CALL)
  local dir = t:tempdir()
  local stub, hold, other = dir .. "/cargo", dir .. "/hold", dir .. "/other"
  local held, otherlog, calls = dir .. "/held.log", dir .. "/other.log", dir .. "/cargo.log"
  fs.write(stub, string.format('#!/bin/sh\necho "$*" >> %q\nexit 0\n', calls))
  for _, h in ipairs({ { hold, held }, { other, otherlog } }) do
    fs.write(h[1], string.format('#!/bin/sh\necho "$*" >> %q\n[ "$1" = -- ] && shift\nexec "$@"\n', h[2]))
  end
  shell.run({ "chmod", "+x", stub, hold, other }, { check = true })
  local r = run(root, "--format json",
    { PROVA_TEST_HOLD = hold, PROVA_TEST_OTHER = other, PROVA_TEST_STUB = stub, PROVA_TEST_OVER = case.over })
  t:expect(r.code, "the leg passes:\n" .. r.stdout):equals(0)
  local function count(log)
    local _, n = (fs.exists(log) and fs.read(log) or ""):gsub("\n", "")
    return n
  end
  t:expect(count(held), "the configured hold is handed the run this many times"):equals(case.configured)
  t:expect(count(otherlog), "this call's own hold is handed it this many times"):equals(case.other)
  -- H's should empty-hold-keeps-the-build-phase: a given hold, {} too, keeps the unheld --no-run build with its own
  -- bound and its cold/warm typing; only a file with no hold configured is plain shell.run.
  t:expect(fs.exists(calls) and fs.read(calls) or "", "the build phase ran, unheld"):contains("--no-run")
end)
end

--- E's must no-hold-still-bounds-the-build (m/80228): a per-call `{}` keeps conduct's build phase, so a build that
--- outruns build_timeout ends as that phase's overrun (cold here, so the host's infra), never as a timeout of the run.
--- hydramq's committed-writer leg (bb7fad83b56e) bounced red when its rebuild ate the run's whole bound. Red with `{}`
--- read as plain shell.run.
local NO_HOLD_BOUNDED = [=[
local cargo = require("prova.cargo")
cargo.configure{ hold = { os.getenv("PROVA_TEST_HOLD"), "--" } }
prova.test("the leg", function(t)
  local r = cargo.conduct({ os.getenv("PROVA_TEST_STUB"), "nextest", "run" },
    { timeout = "60s", env = { CARGO_TARGET_DIR = os.getenv("PROVA_TEST_TARGET") } },
    { hold = {}, build_timeout = "2s" })
  t:expect(r.code, "the held run"):equals(0)
end)
]=]

prova.test("cargo.conduct with extra.hold = {}: a build past its own bound is that phase's overrun, never the run's", {
  requires = { "sh", "rustc" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "120s",
}, function(t)
  local root = t:tempdir() .. "/leg"
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/Cargo.lock", "# version = 3\n")
  fs.write(root .. "/proofs/ut_test.lua", NO_HOLD_BOUNDED)
  local dir = t:tempdir()
  local stub, hold, log, target = dir .. "/cargo", dir .. "/hold", dir .. "/held.log", dir .. "/target"
  fs.mkdir(target)
  fs.write(stub, '#!/bin/sh\nfor a in "$@"; do [ "$a" = --no-run ] && { sleep 20; exit 0; }; done\nexit 0\n')
  fs.write(hold, string.format('#!/bin/sh\necho "$*" >> %q\n[ "$1" = -- ] && shift\nexec "$@"\n', log))
  shell.run({ "chmod", "+x", stub, hold }, { check = true })
  local r = run(root, "--format json", { PROVA_TEST_HOLD = hold, PROVA_TEST_STUB = stub, PROVA_TEST_TARGET = target })
  t:expect(r.code, "not green:\n" .. r.stdout):never():equals(0)
  t:expect(r.stdout, "said as the build phase's overrun, with its bound"):contains("outran its build_timeout 2s")
  t:expect(r.stdout, "cold, so the host's"):contains('"cause":"infra"')
  t:expect(fs.exists(log) and fs.read(log) or "", "no hold was handed anything"):equals("")
end)

--- cargo.overrun, the one judgment of a run past its bound (D m/80738): a gold run's suite asks it as a warm build
--- does, through prova.bin so the subject answers. Each case hands its load by value (host_load), never the machine's.
for _, case in ipairs({
  { case = "a phase that never finished here is the host's", load = "4, 8", last = "nil", whose = "host", says = "cold" },
  { case = "a bound far past its last run on a host with room is the change's", load = "4, 8", last = "100",
    whose = "change", says = "a warm build of this shape takes 100.0 s here" },
  { case = "a bound near its last run is the host's", load = "4, 8", last = "300", whose = "host",
    says = "bound is near" },
  { case = "an over-committed host is the host's", load = "16, 8", last = "100", whose = "host",
    says = "over-committed" },
  { case = "a load that can't be read is the host's", load = "nil, nil", last = "100", whose = "host",
    says = "could not be read" },
}) do
  prova.test("cargo.overrun: " .. case.case, function(t)
    local code = string.format([[
local cargo = require("prova.cargo")
cargo.configure{ host_load = function() return %s end }
local v = cargo.overrun{ bound = "600s", last = %s }
return v.whose .. " | " .. v.why]], case.load, case.last)
    local r = shell.run({ prova.bin, "eval", code }, { timeout = "60s" })
    t:expect(r.code, "prova eval: " .. r.stderr):equals(0)
    t:expect(r.stdout, "whose"):contains(case.whose .. " | ")
    t:expect(r.stdout, "the cause, with its numbers"):contains(case.says)
  end)
end

prova.test("cargo.overrun: a bound that isn't one is refused, naming its form", function(t)
  local r = shell.run({ prova.bin, "eval", 'return require("prova.cargo").overrun{ bound = "soon" }.whose' },
    { timeout = "60s" })
  t:expect(r.code, "refused"):never():equals(0)
  t:expect(r.stdout .. r.stderr, "names the form a bound takes"):contains('as "600s", "1.5m", "10m" or seconds, not soon')
end)

--- A bound is read by the runtime's one duration grammar (prova.seconds), never a narrower copy: "1.5m" and "500ms"
--- are bounds to cargo.overrun as they are to shell.run (H's nit on e-cargo-overrun). Red with the copy back.
prova.test("cargo.overrun reads a bound by the runtime's own grammar", function(t)
  for _, case in ipairs({ { bound = "1.5m", says = "its bound is 90 s" }, { bound = "500ms", says = "its bound is 0.5 s" } }) do
    local code = string.format([[
local cargo = require("prova.cargo")
cargo.configure{ host_load = function() return 4, 8 end }
return cargo.overrun{ bound = %q, last = 1 }.why]], case.bound)
    local r = shell.run({ prova.bin, "eval", code }, { timeout = "60s" })
    t:expect(r.code, case.bound .. " judged, never refused: " .. r.stderr):equals(0)
    t:expect(r.stdout, case.bound .. " in seconds"):contains(case.says)
  end
end)

--- What a held conduct hands its hold (ergon:E/slot-wait-shorter-than-hold): the run's bound and, apart from it, how
--- long the hold may wait. Spent from the run's bound, the wait was at most half of it, so a leg of 1800 s gave up at
--- 900 s behind another that held for 1477 s (five gates lost on 2026-12-12). A row's own timeout shortens the wait,
--- and a row with no room for more than the old rule keeps it, so no row ends sooner than it did. The stand-in hold
--- says what it was handed and runs nothing.
for _, case in ipairs({
  { case = "no row bound: the whole wait", row = "", says = "run=1800 wait=3000" },
  { case = "a row with room for part of it", row = 'timeout = "3600s"', says = "run=1800 wait=17[34]%d" },
  { case = "a row with no room keeps the hold's own rule", row = 'timeout = "2000s"', says = "run=1800 wait=none" },
  { case = "a wait said by configure", row = "", configure = 'hold_wait = "20m",', says = "run=1800 wait=1200" },
  { case = "an idle bound ends after the wait", row = "", idle = 'idle_timeout = "600s",', says = "run=1800 wait=540" },
}) do
prova.test("a held conduct's wait is bounded apart from its run: " .. case.case, { requires = { "sh" } }, function(t)
  local dir = t:tempdir()
  local hold, log = dir .. "/hold", dir .. "/handed"
  fs.write(hold, string.format('#!/bin/sh\necho "run=$PROVA_CONDUCT_TIMEOUT_SECS wait=${PROVA_CONDUCT_WAIT_SECS:-none}" > %q\n', log))
  shell.run({ "chmod", "+x", hold }, { check = true })
  fs.write(dir .. "/leg_test.lua", string.format([[
local cargo = require("prova.cargo")
cargo.configure{ %s hold = { %q, "--" } }
prova.test("the leg", { %s }, function(t)
  t:expect(cargo.conduct({ "/usr/bin/true" }, { %s timeout = "1800s" }).code):equals(0)
end)]], case.configure or "", hold, case.row, case.idle or ""))
  local r = shell.run({ prova.bin, dir .. "/leg_test.lua" }, { cwd = dir, timeout = "60s", merge_stderr = true })
  t:expect(r.code, "the leg ran:\n" .. r.stdout):equals(0)
  t:expect(fs.read(log), "what the hold was handed"):matches(case.says)
end)
end

--- A hold that ends the run at the run's own bound (exit 124, no junit) is the change's red and says so: never infra,
--- which would be gated again for ever, and never a bare missing artifact.
prova.test("a held run ended at its own bound is red, by name", { requires = { "sh" } }, function(t)
  local dir = t:tempdir()
  local hold = dir .. "/hold"
  fs.write(hold, "#!/bin/sh\necho 'ended at its bound' >&2\nexit 124\n")
  shell.run({ "chmod", "+x", hold }, { check = true })
  fs.write(dir .. "/leg_test.lua", string.format([[
local cargo = require("prova.cargo")
cargo.configure{ hold = { %q, "--" } }
prova.test("the leg", function(t) cargo.conduct({ "/usr/bin/true" }, { timeout = "1800s" }) end)]], hold))
  local r = shell.run({ prova.bin, dir .. "/leg_test.lua", "--format", "json" }, { cwd = dir, timeout = "60s", merge_stderr = true })
  t:expect(r.code, "red:\n" .. r.stdout):never():equals(0)
  t:expect(r.stdout, "named"):contains("the conduct's run outran its timeout 1800s, counted from when it was held")
  t:expect(r.stdout, "the change's, never the host's"):never():contains('"cause":"infra"')
end)

--- A bundled package reads no ambient global: a run with no manifest has none, and `[globals] inject` may leave any out.
--- Red with prova.cargo reading `hash` from the globals, where a conduct failed before it ran anything.
prova.test("bundled packages read no ambient module", function(t)
  for _, name in ipairs({ "cargo", "github", "workspace", "double" }) do
    local source = fs.read(prova.root .. "/crates/prova-core/src/packages/prova/" .. name .. ".lua")
    local bare = source:gsub("%-%-[^\n]*", "")
    for _, module in ipairs({ "shell", "fs", "http", "json", "toml", "yaml", "hash", "junit", "sarif", "measure", "date", "url" }) do
      if bare:find("%f[%w_.]" .. module .. "%.[%a_]+%(") then
        t:expect(bare:find("prova%." .. module .. "%f[^%w_]") ~= nil, name .. ".lua takes `" .. module .. "` as prova." .. module)
          :equals(true)
      end
    end
  end
end)

--- prova.time_left(): a row reads what is left of its own bound, nil where nothing bounds it, and rows running side by
--- side each read their own.
prova.test("prova.time_left is the running row's own", function(t)
  local dir = t:tempdir()
  fs.write(dir .. "/left_test.lua", [[
prova.test("unbounded", function(t) t:expect(prova.time_left()):equals(nil) end)
prova.test("its own", { timeout = "100s" }, function(t)
  local first = prova.time_left()
  prova.sleep(50)
  t:expect(prova.time_left() < first and first <= 100 and first > 50):equals(true)
end)
prova.group("grouped", { timeout = "1000s" }, function(g)
  g:test("its group's", function(t)
    prova.sleep(20)
    t:expect(prova.time_left() > 500):equals(true)
  end)
end)]])
  -- The runner's own end (PROVA_RUN_ENDS_AT, which a gate hands its run) is cleared, so "unbounded" means unbounded
  -- here whoever runs this suite: under a CI gate that sets it, the nested row read the gate's ~3 h as its own.
  local r = shell.run({ prova.bin, dir .. "/left_test.lua" },
    { cwd = dir, timeout = "60s", merge_stderr = true, env = { PROVA_RUN_ENDS_AT = "" } })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "all three ran"):contains("3 passed")
end)

--- A runner's end (PROVA_RUN_ENDS_AT, a moment in Unix seconds) bounds a row nothing else bounds, and a run nested in
--- that one reads the same moment.
prova.test("prova.time_left reads the runner's end where nothing nearer bounds the row", function(t)
  local dir = t:tempdir()
  fs.write(dir .. "/runner_test.lua", [[
prova.test("by the runner", function(t)
  local left = prova.time_left()
  t:expect(left ~= nil and left <= 1000 and left > 900):equals(true)
end)]])
  local ends = tostring(os.time() + 1000)
  local r = shell.run({ prova.bin, dir .. "/runner_test.lua" },
    { cwd = dir, timeout = "60s", merge_stderr = true, env = { PROVA_RUN_ENDS_AT = ends } })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "it ran"):contains("1 passed")
end)

--- conduct refuses a build_timeout that isn't a bound before anything runs, never first after its build overran (H's
--- nit on e-cargo-overrun). Red with the check at conduct's start removed: the build runs and leaves its mark.
prova.test("cargo.conduct refuses a build_timeout that isn't a bound before it runs anything", function(t)
  local mark = t:tempdir() .. "/ran"
  local code = string.format([[
return require("prova.cargo").conduct({ "/bin/sh", "-c", "touch %s" }, {}, { hold = {}, build_timeout = "soon" }).code]],
    mark)
  local r = shell.run({ prova.bin, "eval", code }, { timeout = "60s" })
  t:expect(r.code, "refused"):never():equals(0)
  t:expect(r.stdout .. r.stderr, "names the option and the form"):contains(
    'extra.build_timeout is the unheld build\'s bound, as "600s", "1.5m", "10m" or seconds, not soon')
  t:expect(fs.exists(mark), "nothing ran"):equals(false)
end)

--- cargo.last and cargo.finished, the face of conduct's one warm record (D m/81032): a gold run that builds and runs
--- outside conduct reads and writes the same record, never a copy. Each case runs through prova.bin eval in a temp
--- checkout, its target dir handed in env, so the subject answers and the host's targets are never touched.
local function warm_eval(t, body)
  local dir = t:tempdir()
  fs.write(dir .. "/Cargo.lock", "# version = 3\n")
  local code = string.format([[
local cargo = require("prova.cargo")
local cwd, env = %q, { CARGO_TARGET_DIR = %q }
local function last(argv, e) return tostring(cargo.last{ argv = argv, cwd = cwd, env = e or env }) end
%s]], dir, dir .. "/target", body)
  local r = shell.run({ prova.bin, "eval", code }, { timeout = "60s" })
  return r, dir
end

prova.test("cargo.last is nil for a shape that never finished, and the seconds once cargo.finished records it", function(t)
  local r = warm_eval(t, [[
local build = { "cargo", "build", "--workspace" }
local before = last(build)
cargo.finished{ argv = build, cwd = cwd, env = env, seconds = 41.5 }
return before .. " | " .. last(build) .. " | " .. last({ "cargo", "build" }) .. " | "
  .. last(build, { CARGO_TARGET_DIR = env.CARGO_TARGET_DIR, CARGO_PROFILE_DEV_DEBUG = "0" })]])
  t:expect(r.code, "prova eval: " .. r.stderr):equals(0)
  t:expect(r.stdout, "cold, then warm for its own shape only"):contains("nil | 41.5 | nil | nil")
end)

prova.test("cargo.last reads cold once Cargo.lock changes, as conduct's record does", function(t)
  local r = warm_eval(t, [[
local build = { "cargo", "build" }
cargo.finished{ argv = build, cwd = cwd, env = env, seconds = 12 }
local warm = last(build)
local f = io.open(cwd .. "/Cargo.lock", "a"); f:write("# moved\n"); f:close()
return warm .. " | " .. last(build)]])
  t:expect(r.code, "prova eval: " .. r.stderr):equals(0)
  t:expect(r.stdout, "warm, then cold under another lock"):contains("12.0 | nil")
end)

prova.test("what a shape takes is the middle of its last builds: neither one long rebuild nor one with nothing to do moves it", {
  proves = "the record held the last build alone, so after one honestly long rebuild every overrun of that shape read as the host's until a quick build overwrote it; the fastest alone would hold every build to the time of one with nothing to do",
}, function(t)
  local r = warm_eval(t, [[
local build = { "cargo", "build" }
local said = {}
cargo.configure{ host_load = function() return 1, 8 end }
for _, seconds in ipairs({ 40, 900, 0.3, 45, 50, 1000, 1100, 1200 }) do
  cargo.finished{ argv = build, cwd = cwd, env = env, seconds = seconds }
  said[#said + 1] = last(build)
  if seconds == 900 then
    said[#said + 1] = cargo.overrun{ bound = "600s", last = cargo.last{ argv = build, cwd = cwd, env = env } }.whose
  end
end
return table.concat(said, " ")]])
  t:expect(r.code, "prova eval: " .. r.stderr):equals(0)
  -- After 900 the overrun is still the change's. Only the last five count, so a shape that did get longer reads so.
  t:expect(r.stdout):contains("40.0 40.0 change 40.0 40.0 45.0 50.0 50.0 1000.0")
end)

--- One record: a build cargo.conduct finished is warm to cargo.last, by the build's own argv. Red with conduct keeping
--- its record anywhere or in any form but the face's.
prova.test("a build cargo.conduct finished is warm to cargo.last: one record", function(t)
  local r = warm_eval(t, [[
local built = cargo.conduct({ "/bin/sh", "-c", "exit 0" }, { cwd = cwd, env = env }, { hold = {} })
return tostring(built.code) .. " | " .. (cargo.last{ argv = { "/bin/sh", "-c", "exit 0", "--no-run" }, cwd = cwd, env = env } and "warm" or "cold")]])
  t:expect(r.code, "prova eval: " .. r.stderr):equals(0)
  t:expect(r.stdout, "conduct's build recorded where the face reads"):contains("0 | warm")
end)

prova.test("cargo.last and cargo.finished refuse a shape that isn't one, by name", function(t)
  for _, case in ipairs({
    { code = 'return require("prova.cargo").last{ argv = {} }', says = "argv is the build's or run's argv" },
    { code = 'return require("prova.cargo").last{ argv = { "cargo", 7 } }', says = "argv[2] is a number, not a string" },
    { code = 'return require("prova.cargo").finished{ argv = { "cargo" }, seconds = "fast" }', says = "seconds is how long the run took" },
  }) do
    local r = shell.run({ prova.bin, "eval", case.code }, { timeout = "60s" })
    t:expect(r.code, "refused: " .. case.code):never():equals(0)
    t:expect(r.stdout .. r.stderr, "names what a shape is"):contains(case.says)
  end
end)

--- A cargo package at `dir`, its own checkout (a .git dir), built by nothing: what `prova dirs` and cargo.last read.
local function checkout_crate(dir, name)
  fs.mkdir(dir .. "/src")
  fs.mkdir(dir .. "/.git")
  fs.write(dir .. "/Cargo.toml", string.format('[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n', name))
  fs.write(dir .. "/src/lib.rs", "")
end

prova.test("prova dirs answers where a run here builds, and says when there's no cargo project", function(t)
  local root = t:tempdir()
  local crate = root .. "/crate"
  checkout_crate(crate, "dirs_probe")
  local own = crate .. "/target"
  local r = shell.run({ prova.bin, "dirs", "--json" }, { cwd = crate, timeout = "90s", env = { CARGO_TARGET_DIR = own, CARGO_BUILD_BUILD_DIR = own } })
  t:expect(r.code, "prova dirs: " .. r.stderr):equals(0)
  local said = json.decode(r.stdout)
  t:expect(said.target, "a target inside the checkout is its own, kept"):contains("/crate/target")
  local none = shell.run({ prova.bin, "dirs", "--json" }, { cwd = root, timeout = "90s" })
  t:expect(none.code, "no project is said, never an error"):equals(0)
  t:expect(none.stdout, "the empty state, said"):contains("not in a cargo project")
end)

prova.test("prova dirs says it claims the dirs it answers, as a run there does", {
  proves = "a caller who takes it for a pure read is told that it isn't",
}, function(t)
  local crate, space = t:tempdir() .. "/crate", t:tempdir() .. "/space/target"
  checkout_crate(crate, "claims_probe")
  fs.mkdir(space)
  local r = shell.run({ prova.bin, "dirs", "--json" }, { cwd = crate, timeout = "90s", env = { CARGO_TARGET_DIR = space, CARGO_BUILD_BUILD_DIR = space } })
  t:expect(r.code, "prova dirs: " .. r.stderr):equals(0)
  local target = json.decode(r.stdout).target
  t:expect(fs.exists(target .. "/.prova-checkout"), "the dir it answered is claimed: " .. target):is_true()
  for _, argv in ipairs({ { prova.bin, "dirs", "--help" }, { prova.bin, "--help" } }) do
    t:expect(shell.run(argv, { timeout = "30s" }).stdout, table.concat(argv, " ", 2)):contains(".prova-checkout")
  end
end)

--- H's should the-record-sits-with-the-build: a run whose CARGO_TARGET_DIR is checkout A's space records for a cwd in
--- checkout B in the dir a run in B settles into (B's own space under the root's unregistered/), never in A's target,
--- so a swept build reads cold and a fresh render's build never reads another's record warm. Red with the record's dir
--- taken from the process's CARGO_TARGET_DIR.
prova.test("cargo.finished for a cwd in another checkout records where a run there builds, never in this run's target", function(t)
  local base = t:tempdir()
  local a, b, space = base .. "/a", base .. "/b", base .. "/space"
  checkout_crate(a, "probe_a")
  checkout_crate(b, "probe_b")
  fs.mkdir(space .. "/unregistered")
  local a_target = space .. "/warm/a/target"
  fs.mkdir(a_target)
  fs.write(a_target .. "/.prova-checkout", a .. "\n")
  local code = string.format([[
local cargo = require("prova.cargo")
cargo.finished{ argv = { "cargo", "build" }, cwd = %q, seconds = 5 }
return tostring(cargo.last{ argv = { "cargo", "build" }, cwd = %q })]], b, b)
  local r = shell.run({ prova.bin, "eval", code }, { cwd = a, timeout = "120s", env = { CARGO_TARGET_DIR = a_target, CARGO_BUILD_BUILD_DIR = a_target } })
  t:expect(r.code, "prova eval: " .. r.stderr):equals(0)
  t:expect(r.stdout, "warm for B, read where it was written"):contains("5.0")
  t:expect(fs.exists(a_target .. "/" .. "." .. "prova-conduct-warm"), "nothing in A's target"):equals(false)
  t:expect(#fs.glob(space .. "/unregistered", "checkout-*/target/.prova-conduct-warm/*"), "in B's own space"):equals(1)
end)

--- Capacity held for the rows that need it: with `hold_groups`, every row outside
--- the named nextest groups runs first with no hold, then theirs under one, and the two accounts are one. The stand-in
--- hold logs what it is handed. A hold with no capacity loses its own rows alone; a run with none of them asks for
--- nothing; a first leg that stops at a red never asks; and a row neither leg ran is refused by name. The run's record
--- says what each held leg waited for its hold, then held it, and over how many rows: a run that asked for none says none.
--- A held leg that exits with no account of its own loses its rows alone, named with its words, and the first leg's
--- stand (seen at a gate: the unheld leg's 2928 rows read as zero cases once the held leg wrote none).
local GROUPED = [=[
local cargo = require("prova.cargo")
cargo.configure{ hold = { os.getenv("PROVA_TEST_HOLD"), "--" }, hold_groups = { os.getenv("PROVA_TEST_GROUP") or "db" } }
local deputy = prova.fixture("nextest-junit", Scope.File, function()
  local artifact = prova.root .. "/target/nextest/prova/junit.xml"
  local argv = { "cargo", "nextest", "run", "--profile", "prova", "-j", "2" }
  local filter = os.getenv("PROVA_TEST_FILTER")
  if filter then argv[#argv + 1] = "-E"; argv[#argv + 1] = filter end
  cargo.conduct(argv, { cwd = prova.root, merge_stderr = true, timeout = "1200s" }, { artifact = artifact })
  return artifact
end)
local hold = { prova.writes("cargo") }
prova.test("the whole account", { locks = hold }, function(t)
  local r = junit.verify(t, { results = t:use(deputy) })
  local names = {}
  for _, c in ipairs(r.cases) do names[#names + 1] = c.name:gsub("^tests::", "") end
  table.sort(names)
  print("ACCOUNT " .. table.concat(names, " "))
end)
prova.test("the plain row's claim", { locks = hold }, function(t) junit.claim(t, t:use(deputy), { "tests::plain" }) end)
]=]

local grouped = prova.fixture("grouped-conduct", Scope.Test, function(ctx)
  local root = ctx:tempdir() .. "/grouped"
  for _, d in ipairs({ "/src", "/proofs", "/.config" }) do fs.mkdir(root .. d) end
  fs.write(root .. "/Cargo.toml", '[package]\nname = "grouped"\nversion = "0.1.0"\nedition = "2021"\n')
  fs.write(root .. "/src/lib.rs", [=[
#[cfg(test)]
mod tests {
    #[test] fn plain() { if std::env::var_os("PROVA_TEST_RED").is_some() { println!("seen before it broke"); panic!("broke"); } }
    #[test] fn db_one() {}
    #[test] fn db_two() {}
    #[test] fn db_lone() {}
}
]=])
  -- db_lone is the profile's own group's, which nextest reads before the default's, so it is none of db's.
  fs.write(root .. "/.config/nextest.toml", [=[
[test-groups]
db = { max-threads = 1 }
lone = { max-threads = 1 }
[profile.prova]
fail-fast = true
junit = { path = "junit.xml" }
[[profile.prova.overrides]]
filter = "test(db_lone)"
test-group = "lone"
[[profile.default.overrides]]
filter = '''
  test(/db_/)
'''
test-group = "db"
]=])
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/ut_test.lua", GROUPED)
  shell.run({ "cargo", "generate-lockfile", "--offline" }, { cwd = root, check = true })
  return root
end)

local LISTED = "ACCOUNT db_lone db_one db_two plain"
for _, case in ipairs({
  { case = "the groups' rows alone run under it", holds = 1, says = LISTED, wait = 3000, body = 'sleep 2; exec "$@"',
    record = { rows = 2, waited = 1000 } },
  { case = "one with no capacity loses their rows alone", holds = 1, body = "sleep 2; echo 'infra: no slot' >&2; exit 75",
    infra = 1, says = "2 deputed case(s) never ran", record = { rows = 0, waited = 1000, held = 0 } },
  { case = "a run with none of their rows asks for none", holds = 0, env = { PROVA_TEST_FILTER = "not test(/db_(one|two)/)" },
    says = "ACCOUNT db_lone plain" },
  { case = "a run of their rows alone is held whole", holds = 1, env = { PROVA_TEST_FILTER = "test(/db_(one|two)/)" },
    red = "tests::plain is missing from the account", says = "ACCOUNT db_one db_two", record = { rows = 2, waited = 0 } },
  { case = "a first leg that stops at a red never asks", holds = 0, env = { PROVA_TEST_RED = "1" }, red = "broke",
    says = "seen before it broke" },
  { case = "a red first leg that doesn't stop asks, and both are told", holds = 1, env = { PROVA_TEST_RED = "1" },
    goes_on = true, red = "broke", says = "seen before it broke" },
  { case = "a row neither leg ran is refused by name", holds = 1, body = 'exec "$@" -- --skip db_two',
    red = "grouped tests::db_two", says = "were run by neither leg" },
  { case = "a held leg that writes no account loses its own rows alone, said in its words", holds = 1,
    body = "echo 'hold: refused by its own check' >&2; exit 1",
    red = "the held leg exited 1 and wrote no account", says = "hold: refused by its own check",
    plain_passes = true },
  { case = "a group no test is given is refused by name", holds = 0, env = { PROVA_TEST_GROUP = "bd" },
    red = "hold_groups names bd", says = "no override of profile prova" },
  { case = "its wait ends inside the runner's own end", holds = 1, ends = 1200 + 60 + 300, says = LISTED,
    wait = 300 },
  { case = "a marker a killed run left a day ago is removed, and one of today is another run's", holds = 1,
    says = LISTED, markers = true },
}) do
prova.test("a hold for named groups: " .. case.case, {
  requires = { "cargo", "cargo-nextest", "sh" },
  covers = "docs/plans/module-proofs.md#2-the-adapter-answers-one-question",
  timeout = "900s",
}, function(t)
  local root, dir = t:use(grouped), t:tempdir()
  if case.goes_on then
    local cfg = root .. "/.config/nextest.toml"
    fs.write(cfg, (fs.read(cfg):gsub("fail%-fast = true", "fail-fast = false")))
  end
  local hold, log = dir .. "/hold", dir .. "/held.log"
  fs.write(hold, string.format('#!/bin/sh\necho "wait=$PROVA_CONDUCT_WAIT_SECS $*" | tr "\\n" " " >> %q\necho >> %q\n[ "$1" = -- ] && shift\n%s\n',
    log, log, case.body or 'exec "$@"'))
  shell.run({ "chmod", "+x", hold }, { check = true })
  local env = { PROVA_TEST_HOLD = hold }
  for k, v in pairs(case.env or {}) do env[k] = v end
  if case.ends then env.PROVA_RUN_ENDS_AT = tostring(os.time() + case.ends) end
  local old, live
  if case.markers then
    env.TMPDIR = dir .. "/tmp"
    -- A gate's host names its own scratch root, which the nested run would take as its TMPDIR over this one.
    env.PROVA_GATE_TMPDIR = ""
    old = string.format("%s/prova-hold-%d-1-dead", env.TMPDIR, os.time() - 2 * 24 * 3600)
    live = string.format("%s/prova-hold-%d-1-live", env.TMPDIR, os.time() - 600)
    fs.write(old, "1\n")
    fs.write(live, "1\n")
  end
  local r = run(root, "--format json", env)
  if case.markers then
    t:expect(fs.exists(old), "the killed run's marker is gone"):is_false()
    t:expect(fs.exists(live), "another run's live marker is kept"):is_true()
  end
  local held = fs.exists(log) and fs.read(log) or ""
  local _, holds = held:gsub("\n", "")
  t:expect(holds, "how many holds were asked for:\n" .. held .. "\n--- the run:\n" .. r.stdout):equals(case.holds)
  t:expect(r.stdout, "what the run says"):contains(case.says)
  if case.red or case.infra then
    t:expect(r.code, "not green:\n" .. r.stdout):never():equals(0)
  else
    t:expect(r.code, "green:\n" .. r.stdout):equals(0)
  end
  if case.red then t:expect(r.stdout, "the red, by name"):contains(case.red) end
  if case.plain_passes then
    t:expect(r.stdout, "the first leg's account stands"):matches('"outcome":"passed","path":"the plain row\'s claim"')
  end
  local _, infra = r.stdout:gsub('"cause":"infra"', "")
  if case.infra then
    t:expect(infra, "the whole account is the host's:\n" .. r.stdout):gte(1)
    t:expect(r.stdout, "the plain row's claim holds"):matches('"outcome":"passed","path":"the plain row\'s claim"')
  else
    t:expect(infra, "never infra:\n" .. r.stdout):equals(0)
  end
  local said, build_ms = {}, nil
  for _, m in ipairs(json.decode(fs.read(root .. "/.prova/var/last-run.json")).measurements) do
    if m.name:find("^hold%.") then said[m.name] = m.value end
    if m.name == "build.ms.prova" then build_ms = m.value end
  end
  if not case.red or case.holds > 0 then
    t:expect(build_ms, "how long its build took is in the run's record"):gte(0)
  end
  if case.record then
    t:expect(said["hold.rows.prova"], "the rows that ran under it"):equals(case.record.rows)
    t:expect(said["hold.wait_ms.prova"], "what it waited"):gte(case.record.waited)
    t:expect(said["hold.wait_ms.prova"], "never the tests' own time"):lt(case.record.waited + 60000)
    if case.record.held then t:expect(said["hold.held_ms.prova"], "never held"):equals(case.record.held) end
    t:expect(said["hold.held_ms.prova"], "and what it held"):gte(0)
  elseif case.holds == 0 then
    t:expect(next(said), "nothing was held, so nothing is said"):is_nil()
  end
  if case.wait then
    local waited = tonumber(held:match("wait=(%d+)"))
    t:expect(waited, "the longest wait it is handed"):lte(case.wait)
    t:expect(waited, "no shorter than the build took"):gt(case.wait - 200)
  end
end)
end
