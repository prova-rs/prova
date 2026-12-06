--- "Not now": a run whose build horai refused admission has no verdict.
---
--- `horai run` exits 75 (EX_TEMPFAIL) when the disk budget can't admit a build. Whatever fails after
--- that says nothing about the change, so the run must not be red: it ends 75 and its record's verdict
--- is `not-now`, which a gate (Herald) reads as "try again later", never a bounce. Only a refusal from
--- the horai that WRAPPED the build counts; a command of the proof's own that happens to end 75 is an
--- ordinary failure, or anything could launder red into "not now".

--- A horai that counts sessions (its usage names HORAI_SESSION) and ends every build 75. With
--- `records`, it refuses admission and records the refusal under the session, answering
--- `horai refused <session>` as horai does; without, the 75 is the build's own, passed through.
local function project(ctx, body, records)
  local root = ctx:tempdir()
  local bin = root .. "/bin"
  fs.mkdir(bin)
  fs.mkdir(root .. "/refusals")
  fs.write(bin .. "/horai", ([[#!/bin/sh
R=%s/refusals
if [ "$1" = run ] && [ $# -eq 1 ]; then
  echo "run: usage: horai run -- <command> (HORAI_SESSION)" >&2
  exit 2
fi
if [ "$1" = refused ]; then
  test -f "$R/$2"
  exit $?
fi
if [ %s = yes ]; then
  : > "$R/$HORAI_SESSION"
  echo "horai: admission refused: the build dir is over budget" >&2
fi
exit 75
]]):format(root, records and "yes" or "no"))
  shell.run({ "chmod", "+x", bin .. "/horai" }, { check = true })
  local proj = root .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/build_test.lua", body)
  return proj, bin
end

local function run(proj, bin)
  -- PROVA_HORAI is set to 1 explicitly: a gate running this suite may itself say PROVA_HORAI=0.
  local r = shell.run({ prova.bin }, {
    cwd = proj,
    merge_stderr = true,
    env = { PATH = bin .. ":" .. os.getenv("PATH"), PROVA_HORAI = "1" },
  })
  return r, json.decode(fs.read(proj .. "/.prova/var/last-run.json"))
end

prova.test("a build horai refused ends the run 75 with no verdict", {
  proves = "a refused admission is the environment not being ready, never a failed proof",
}, function(t)
  local proj, bin = project(t, [[
prova.test("builds", function(t)
  local r = shell.run({ "cargo", "build" }, { merge_stderr = true })
  t:expect(r.code):equals(0)
end)
]], true)
  local r, record = run(proj, bin)
  t:expect(r.code, r.stdout):equals(75)
  t:expect(r.stdout):contains("not now")
  t:expect(record.verdict):equals("not-now")
end)

prova.test("a proof's own command ending 75 is still red", {
  proves = "only the wrapping horai's refusal is 'not now'; an unwrapped exit 75 can't launder red",
}, function(t)
  local proj, bin = project(t, [[
prova.test("ends 75", function(t)
  local r = shell.run({ "sh", "-c", "exit 75" }, { merge_stderr = true })
  t:expect(r.code):equals(0)
end)
]])
  local r, record = run(proj, bin)
  t:expect(r.code, r.stdout):equals(1)
  t:expect(record.verdict):equals("red")
end)

prova.test("a wrapped build's own exit 75, with no horai refusal recorded, is red", {
  proves = "75 is ambiguous: horai run passes its child's exit through, so only horai's record of a refusal makes it 'not now' (D m/8928)",
}, function(t)
  local proj, bin = project(t, [[
prova.test("builds", function(t)
  local r = shell.run({ "cargo", "build" }, { merge_stderr = true })
  t:expect(r.code):equals(0)
end)
]], false)
  local r, record = run(proj, bin)
  t:expect(r.code, r.stdout):equals(1)
  t:expect(r.stdout):contains("exit 75 without a horai refusal")
  t:expect(record.verdict):equals("red")
end)

prova.test("a refused run never pairs with a later pass to make a flake", {
  proves = "a not-now run judged nothing, so it lends no failure to the next run's flake watch: refused, then admitted on the same tree, is green, never flaky (L, 2026-11-11: a budget raised mid-gate made Herald record a refusal as a flake)",
}, function(t)
  local root = t:tempdir()
  local bin = root .. "/bin"
  fs.mkdir(bin)
  fs.mkdir(root .. "/refusals")
  -- Refuses (and records it) while `full` exists; past that, admits and the build "succeeds".
  fs.write(bin .. "/horai", ([[#!/bin/sh
R=%s
if [ "$1" = run ] && [ $# -eq 1 ]; then
  echo "run: usage: horai run -- <command> (HORAI_SESSION)" >&2
  exit 2
fi
if [ "$1" = refused ]; then
  test -f "$R/refusals/$2"
  exit $?
fi
if [ -f "$R/full" ]; then
  : > "$R/refusals/$HORAI_SESSION"
  exit 75
fi
exit 0
]]):format(root))
  shell.run({ "chmod", "+x", bin .. "/horai" }, { check = true })
  fs.write(root .. "/full", "")
  local proj = root .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/build_test.lua", [[
prova.test("builds", function(t)
  local r = shell.run({ "cargo", "build" }, { merge_stderr = true })
  t:expect(r.code):equals(0)
end)
]])
  shell.run({ "git", "init", "-q" }, { cwd = proj, check = true })
  shell.run({ "git", "add", "prova.toml", "proofs" }, { cwd = proj, check = true })

  local refused, first = run(proj, bin)
  t:expect(refused.code, refused.stdout):equals(75)
  t:expect(first.verdict):equals("not-now")

  fs.remove_all(root .. "/full")
  local admitted, second = run(proj, bin)
  t:expect(admitted.code, admitted.stdout):equals(0)
  t:expect(second.verdict, "the pass after a refusal is green, not a flake"):equals("green")
  t:expect(second.summary.flaky):equals(0)
end)

--- A horai whose wrapped conduct (`cargo nextest run`) fails with `code` (not 75), nesting as Horai does (horai
--- l-nested-refusal, L m/75661): `horai run` strips HORAI_SESSION from its child and hands it HORAI_PARENT_SESSION, the
--- session it consumed. With `records`, a horai run inside the conduct (a test that builds, typhon's upgrade.prova.lua)
--- is refused admission and records the refusal under its own session (it has none) and its parent, as horai's
--- refusals::sessions does; it never sees HORAI_SESSION.
local function nested(ctx, code, records)
  local root = ctx:tempdir()
  local bin = root .. "/bin"
  fs.mkdir(bin)
  fs.mkdir(root .. "/refusals")
  fs.write(bin .. "/horai", ([[#!/bin/sh
R=%s/refusals
if [ "$1" = run ] && [ $# -eq 1 ]; then
  echo "run: usage: horai run -- <command> (HORAI_SESSION)" >&2
  exit 2
fi
if [ "$1" = refused ]; then
  test -f "$R/$2"
  exit $?
fi
if [ "$1" = nested ]; then
  # The refused build inside the conduct: no session of its own, only the parent it was handed.
  test -z "$HORAI_SESSION" || { echo "nested run saw HORAI_SESSION: horai strips it" >&2; exit 3; }
  : > "$R/$HORAI_PARENT_SESSION"
  echo "horai: admission refused: needs 320.0 GB floor, 264.7 GB free (not now: retry later)" >&2
  exit 75
fi
# `horai run -- <conduct>`: the child is handed the consumed session as its parent, never the session itself.
export HORAI_PARENT_SESSION="$HORAI_SESSION"
unset HORAI_SESSION
if [ %s = yes ]; then
  "$0" nested
fi
exit %d
]]):format(root, records and "yes" or "no", code))
  shell.run({ "chmod", "+x", bin .. "/horai" }, { check = true })
  local proj = root .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/build_test.lua", [[
prova.test("conducts", function(t)
  local r = shell.run({ "cargo", "nextest", "run" }, { merge_stderr = true })
  t:expect(r.code):equals(0)
end)
]])
  return proj, bin
end

prova.test("a refusal nested inside a failing conduct ends the run not-now", {
  proves = "typhon d570db0 (12-05) bounced for the host's disk: a horai run inside a nextest case was refused admission, nextest exited 100, and only a conduct ending 75 was asked about. A conduct that fails while its session holds a refusal judged nothing, so the run is not-now, never red (ergon:E/nested-not-now-is-not-now)",
}, function(t)
  local proj, bin = nested(t, 100, true)
  local r, record = run(proj, bin)
  t:expect(r.code, r.stdout):equals(75)
  t:expect(r.stdout):contains("not now")
  t:expect(record.verdict):equals("not-now")
end)

prova.test("a conduct failing with no refusal in its session is still red", {
  proves = "asking horai after any failed conduct launders nothing: with no refusal recorded under the session, a failure is the change's",
}, function(t)
  local proj, bin = nested(t, 100, false)
  local r, record = run(proj, bin)
  t:expect(r.code, r.stdout):equals(1)
  t:expect(record.verdict):equals("red")
end)
