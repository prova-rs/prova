-- The console is masked like every artifact (docs/design/gate-signals.md#console-is-redacted): in CI
-- it is the job log. Each proof runs a child prova whose proof prints a secret every way a suite can,
-- and reads what reached the terminal, stdout and stderr apart, as a CI log reader would.

local SECRET = "s3cret-value-for-the-console"
local GH = "ghp_" .. string.rep("Cd2", 12)

local function project(t)
  local root = t:tempdir()
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/a_test.lua", string.format([[
prova.test("leaks", function(t)
  local tok = os.getenv("DEPLOY_TOKEN")
  print("::add-mask::" .. tok)
  print("print", tok)
  io.write("write ", %q, "\n")
  io.stdout:write("stdout ", tok, "\n")
  io.stderr:write("stderr ", tok, "\n")
  io.output():write("output ", tok, "\n")
  -- A secret in pieces: across one write's arguments, and across calls, on one line.
  local jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NSJ9.c2lnbmF0dXJlX3ZhbHVl"
  io.write("args ", jwt:sub(1, 10), jwt:sub(11, 30), jwt:sub(31), "\n")
  io.write("halves ", jwt:sub(1, 10))
  io.write(jwt:sub(11), "\n")
  io.stderr:write("errhalves ", jwt:sub(1, 10))
  io.stderr:write(jwt:sub(11), "\n")
  io.write("byname ", tok:sub(1, 6))
  io.write(tok:sub(7), "\n")
  t:log("log " .. tok)
  io.write("tail ", tok)
  t:expect("message " .. tok):equals("x")
end)
]], GH))
  return root
end

local ENV = { DEPLOY_TOKEN = SECRET, GITHUB_EVENT_NAME = "", GITHUB_SHA = "", NO_COLOR = "1" }

-- What reached the terminal, less the one line that registers the mask (the runner never shows it).
local function shown(text)
  local rest, n = text:gsub("::add%-mask::" .. SECRET:gsub("%-", "%%-") .. "\n", "")
  return rest, n
end

prova.test("what a run prints is masked, whichever way a proof printed it, and ::add-mask:: passes whole", {
  covers = "docs/design/gate-signals.md#console-is-redacted",
}, function(t)
  local root = project(t)
  local r = shell.run({ prova.bin }, { cwd = root, timeout = "120s", env = ENV })
  t:expect(r.code, r.stdout .. r.stderr):equals(1)
  local both = r.stdout .. r.stderr
  local rest, registered = shown(both)
  t:expect(registered, "the ::add-mask:: line reaches the runner whole, once"):equals(1)
  t:expect(rest, "no secret by name"):never():contains(SECRET)
  t:expect(rest, "no secret by shape"):never():contains(GH)
  t:expect(rest, "no JWT claims, whole or in pieces"):never():contains("eyJzdWIiOiIxMjM0NSJ9")
  for _, said in ipairs({ "print\t[redacted:DEPLOY_TOKEN]", "write [redacted:github-token]",
    "stdout [redacted:DEPLOY_TOKEN]", "stderr [redacted:DEPLOY_TOKEN]", "[redacted:DEPLOY_TOKEN]\"",
    "output [redacted:DEPLOY_TOKEN]", "args [redacted:jwt]", "halves [redacted:jwt]",
    "errhalves [redacted:jwt]", "byname [redacted:DEPLOY_TOKEN]" }) do
    t:expect(rest, said):contains(said)
  end
  -- A line left without its newline is written at its row's end, with its row, before the row's verdict.
  local tail, verdict = r.stdout:find("tail [redacted:DEPLOY_TOKEN]", 1, true), r.stdout:find("FAIL  leaks", 1, true)
  t:expect(tail ~= nil and verdict ~= nil and tail < verdict, "the held tail precedes its row's verdict:\n" .. r.stdout)
    :is_true()
end)

prova.test("under --format json the stream is masked, and every line still parses", {
  covers = "docs/design/gate-signals.md#console-is-redacted",
}, function(t)
  local root = project(t)
  local r = shell.run({ prova.bin, "--format", "json" }, { cwd = root, timeout = "120s", env = ENV })
  t:expect(r.code, r.stderr):equals(1)
  t:expect(r.stdout, "the report"):never():contains(SECRET)
  t:expect(r.stdout, "the report"):contains("[redacted:DEPLOY_TOKEN]")
  local lines = 0
  for line in r.stdout:gmatch("[^\n]+") do
    lines = lines + 1
    t:expect(pcall(json.decode, line), line):equals(true)
  end
  t:expect(lines > 0, "events were written"):equals(true)
  local rest = shown(r.stderr)
  t:expect(rest, "a suite's print, moved to stderr"):never():contains(SECRET)
  t:expect(rest, "a suite's print, moved to stderr"):contains("print\t[redacted:DEPLOY_TOKEN]")
  t:expect(r.stdout .. rest, "no JWT claims"):never():contains("eyJzdWIiOiIxMjM0NSJ9")
  t:expect(rest, "io.output(), moved to stderr"):contains("output [redacted:DEPLOY_TOKEN]")
end)

prova.test("clippy refuses each raw way to the terminal, so a new one can't creep back", {
  switch = "quality",
  locks = { prova.writes("cargo") },
  covers = "docs/design/gate-signals.md#console-is-redacted",
}, function(t)
  local dir = t:tempdir()
  fs.mkdir(dir .. "/src")
  fs.write(dir .. "/Cargo.toml", '[package]\nname = "planted"\nversion = "0.0.0"\nedition = "2021"\n[workspace]\n')
  -- The repository's own clippy.toml: the same file the workspace gate reads.
  fs.write(dir .. "/clippy.toml", fs.read(prova.root .. "/clippy.toml"))
  fs.write(dir .. "/src/main.rs", [[
use std::io::Write;
fn main() {
    println!("a");
    print!("b");
    eprintln!("c");
    eprint!("d");
    let _ = writeln!(std::io::stdout(), "e");
    let _ = writeln!(std::io::stderr(), "f");
    let _ = std::process::Command::new("true").stdout(std::process::Stdio::inherit()).status();
}
]])
  local r = shell.run({ "cargo", "clippy", "--", "-D", "warnings" }, {
    cwd = dir, merge_stderr = true, timeout = "300s", env = { CARGO_TARGET_DIR = dir .. "/target" },
  })
  t:expect(r.code, r.stdout):never():equals(0)
  for _, banned in ipairs({ "std::println", "std::print`", "std::eprintln", "std::eprint`", "std::io::stdout",
    "std::io::stderr", "std::process::Stdio::inherit" }) do
    t:expect(r.stdout, banned):contains("disallowed")
    t:expect(r.stdout, banned):contains(banned)
  end
end)
