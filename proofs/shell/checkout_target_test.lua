--- Two checkouts never share a cargo target (ergon:E/prova-worktree-own-target, C's report). A session launched in
--- a home exports the home's CARGO_TARGET_DIR and CARGO_BUILD_BUILD_DIR, and a git worktree made inside the home
--- inherits them: `prova lock cargo -- cargo nextest run` there built on the home's space, and cargo, which names a
--- path crate's units by workspace-relative path and judges them by mtime, compiled the worktree against the home's
--- newer crate. Through `prova.bin` (the subject): the home keeps its pair, the nested worktree builds in its own
--- space in the space root's catch-all class (`<root>/unregistered/checkout-<hash>`, claimed for it), said by name, and
--- a pair outside every checkout is kept as given.
---
--- The command `prova lock` wraps is a stand-in named `cargo` that prints the two dirs it was handed, so the proof
--- reads exactly what cargo would build into, without building.

local function sh(t, cmd, cwd)
  local r = shell.run(cmd, { cwd = cwd, merge_stderr = true, timeout = "60s" })
  t:expect(r.code, r.stdout):equals(0)
  return r
end

--- A committed cargo package with a prova.toml at `dir`, its own git checkout.
local function checkout(t, dir)
  fs.mkdir(dir .. "/src")
  fs.write(dir .. "/Cargo.toml", '[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2021"\n')
  fs.write(dir .. "/src/lib.rs", "")
  fs.write(dir .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(dir .. "/.gitignore", "target\nwt\n")
  sh(t, { "git", "init", "-q", "." }, dir)
  sh(t, { "git", "add", "-A" }, dir)
  sh(t, { "git", "-c", "user.name=p", "-c", "user.email=p@p", "commit", "-q", "-m", "probe" }, dir)
end

--- `prova lock cargo -- <stand-in> build` at `cwd` with the pair `space` exported: what the stand-in was handed.
local function locked(t, shim, cwd, space)
  local r = shell.run({ prova.bin, "lock", "cargo", "--", shim, "build" }, {
    cwd = cwd,
    merge_stderr = true,
    timeout = "120s",
    env = { CARGO_TARGET_DIR = space .. "/target", CARGO_BUILD_BUILD_DIR = space .. "/build" },
  })
  t:expect(r.code, r.stdout):equals(0)
  return r.stdout
end

prova.test("a worktree nested in a home never builds on the home's target or build dir", {
  proves = "C's E0533/E0004: a worktree inside substrate--C's home took the home's build-dir lease and built on its warm target, so a gate there is green or red for a tree that isn't the head",
}, function(t)
  local d = t:tempdir()
  local shim = d .. "/bin/cargo"
  fs.mkdir(d .. "/bin")
  fs.write(shim, '#!/bin/sh\necho "TARGET=$CARGO_TARGET_DIR"\necho "BUILD=$CARGO_BUILD_BUILD_DIR"\n')
  sh(t, { "chmod", "+x", shim })
  -- A space root as on the build volume: class dirs warm/ and unregistered/, the home's space in warm/.
  local home, root = d .. "/home", d .. "/build"
  local space = root .. "/warm/space"
  fs.mkdir(root .. "/warm")
  fs.mkdir(root .. "/unregistered")
  fs.mkdir(home)
  checkout(t, home)
  sh(t, { "git", "worktree", "add", "-q", "--detach", "wt" }, home)

  local at_home = locked(t, shim, home, space)
  t:expect(at_home, "the home keeps its pair"):contains("TARGET=" .. space .. "/target")
  t:expect(at_home):contains("BUILD=" .. space .. "/build")

  local in_wt = locked(t, shim, home .. "/wt", space)
  t:expect(in_wt, "said by name"):contains("CARGO_BUILD_BUILD_DIR named")
  t:expect(in_wt):contains("another checkout's space")
  -- In the space root's unregistered/, the only class Horai's scan finds unopened builds in (beside warm/space it is
  -- never measured, aged or reclaimed), never under the checkout (a worktree builds tens of GB; off the space root it
  -- fills the internal drive), and claimed for the worktree there by value.
  local own = in_wt:match("TARGET=([^\n]*)/target\n")
  t:expect(own ~= nil, in_wt):is_true()
  t:expect(own, "the worktree's own space, in the root's unregistered/"):matches("/build/unregistered/checkout%-%x+$")
  t:expect(own:find("/warm/", 1, true), "never beside the home's warm space: " .. own):equals(nil)
  t:expect(own:find("/home/wt", 1, true), "never under the checkout: " .. own):equals(nil)
  t:expect(in_wt, "and its own build dir there"):contains("BUILD=" .. own .. "/build\n")
  t:expect(fs.read(own .. "/.prova-checkout"), "the space is the worktree's, by value"):contains("/home/wt")
  for _, handed in ipairs({ in_wt:match("TARGET=([^\n]*)"), in_wt:match("BUILD=([^\n]*)") }) do
    t:expect(handed:find("/space/", 1, true), "cargo is handed nothing of the home's space: " .. handed):equals(nil)
  end

  local again = locked(t, shim, home, space)
  t:expect(again, "the home still keeps its own"):contains("BUILD=" .. space .. "/build")
end)

prova.test("a pair outside every checkout is kept as given", {
  proves = "the fix replaces only another checkout's dirs: a gate's own CARGO_TARGET_DIR (Herald's work/target) or a user's explicit choice is never moved",
}, function(t)
  local d = t:tempdir()
  local shim = d .. "/bin/cargo"
  fs.mkdir(d .. "/bin")
  fs.write(shim, '#!/bin/sh\necho "TARGET=$CARGO_TARGET_DIR"\necho "BUILD=$CARGO_BUILD_BUILD_DIR"\n')
  sh(t, { "chmod", "+x", shim })
  local tree, space = d .. "/tree", d .. "/mine"
  fs.mkdir(tree)
  checkout(t, tree)
  local out = locked(t, shim, tree, space)
  t:expect(out, "kept as given"):contains("TARGET=" .. space .. "/target")
  t:expect(out):contains("BUILD=" .. space .. "/build")
  t:expect(out:find("another checkout", 1, true), out):equals(nil)
end)

prova.test("a nested checkout keeps a build dir only it resolves, and never one its parent resolves too", {
  proves = "cargo's build-dir templated by {workspace-path-hash} is each workspace's own, yet a project generated inside a checkout had it called the enclosing one's: its build moved, and what read the dir cargo named found an older build's binary",
}, function(t)
  local d = t:tempdir()
  local outer, root = d .. "/outer", d .. "/build"
  fs.mkdir(root .. "/unregistered")
  for _, dir in ipairs({ outer, outer .. "/wt" }) do
    fs.mkdir(dir)
    checkout(t, dir)
  end
  fs.mkdir(outer .. "/.cargo")
  local function dirs(build_dir)
    fs.write(outer .. "/.cargo/config.toml", '[build]\nbuild-dir = "' .. root .. "/unregistered/" .. build_dir .. '"\n')
    local r = shell.run({ "env", "-u", "CARGO_TARGET_DIR", "-u", "CARGO_BUILD_BUILD_DIR", "-u", "CARGO_BUILD_TARGET_DIR",
      prova.bin, "dirs", "--json" }, { cwd = outer .. "/wt", timeout = "60s" })
    t:expect(r.code, r.stderr):equals(0)
    return json.decode(r.stdout), r.stderr
  end

  local own, said = dirs("{workspace-path-hash}")
  t:expect(own.target, "cargo's own target"):matches("/outer/wt/target$")
  t:expect(own.build:find("checkout-", 1, true), "cargo's own build dir: " .. own.build):equals(nil)
  t:expect(said:find("another checkout", 1, true), said):equals(nil)

  local moved, why = dirs("shared")
  t:expect(moved.build, "one dir for both is the enclosing checkout's"):matches("/unregistered/checkout%-%x+/build$")
  t:expect(why):contains("another checkout's space")
end)
