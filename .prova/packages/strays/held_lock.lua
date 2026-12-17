--- A real second prova holding a lock token, for the proofs of contention: a lock wait can't be simulated
--- in-process, since a flock excludes open files and one process holding its own lock proves nothing.
---
--- A hold ends by an event, never by a clock: at a fixed length, a loaded host (a ship sweep, 2026-12-12) took longer
--- than the hold to start the next prova, so a row read a token already released.

local M = {}

--- The token, safe to embed in a Lua pattern: they are full of `-`, a quantifier there, not a literal.
function M.pat(s)
  return (s:gsub("[%^%$%(%)%%%.%[%]%*%+%-%?]", "%%%0"))
end

--- What `prova locks --machine` says right now.
function M.survey()
  return shell.run({ prova.bin, "locks", "--machine" }, { merge_stderr = true, timeout = "30s" }).stdout
end

--- The box-wide directory machine tokens live in, as the survey prints it.
function M.machine_dir()
  local dir = M.survey():match("machine%s+%(([^)\n]+)%)")
  assert(dir, "`prova locks --machine` names the directory its tokens live in")
  return dir
end

--- A machine-wide token unique to this test, so a concurrent agent's run can never contend with ours: machine locks
--- live in a box-wide directory, where a fixed name would be a shared secret. Its files go when the test ends, after
--- every process the test started (a defer runs last in, first out, so take the token first): nobody else knows the
--- name, so nobody can be opening them. Left behind, 4,800 had piled up on one host in nine days (2026-12-12).
---
--- Unique across runs as well as within one: a tempdir is `run-<pid>/<n>`, and `<n>` alone is a counter every run
--- starts at 0, so two runs at once (two sweeps on one host) named the same token and released each other's reads.
function M.token(t, prefix, suffix)
  local run, nth = t:tempdir():match("([^/\\]+)[/\\]([^/\\]+)$")
  local tok = prefix .. "-" .. run .. "-" .. nth .. "-" .. suffix
  local dir = M.machine_dir()
  t:defer(function()
    fs.remove_all(dir .. "/" .. tok .. ".lock")
    fs.remove_all(dir .. "/" .. tok .. ".holders")
  end)
  return tok
end

--- Hold `tok` in a detached prova until `release()` is called, returning once it REALLY holds: the held command, which
--- runs only under the lock, says so first. Machine-scoped, or the package's at `opts.package`. The held command gives
--- up by itself after some minutes, so a proof killed mid-way leaves no holder behind.
function M.hold(t, tok, opts)
  local dir = t:tempdir("hold-" .. tok)
  local held, release = dir .. "/held", dir .. "/release"
  local argv = { prova.bin, "lock", tok }
  if not (opts and opts.package) then argv[#argv + 1] = "--machine" end
  for _, a in ipairs({ "--", "sh", "-c",
    ': > "$1"; i=0; until [ -e "$2" ] || [ "$i" -ge 6000 ]; do i=$((i+1)); sleep 0.05; done',
    "held", held, release }) do argv[#argv + 1] = a end
  local proc = shell.spawn(argv, opts and opts.package and { cwd = opts.package } or nil)
  t:defer(function() proc:stop() end)
  prova.retry(function() return fs.exists(held) end,
    { timeout = "60s", every = "20ms", message = "the holder never took " .. tok })
  return {
    release = function()
      fs.write(release, "")
      proc:wait()
    end,
  }
end

--- Run `argv` against a held token, letting the hold go once `said` is in its output: the wait is as long as the
--- narration needs and no longer. Returns its exit code and everything it said.
function M.run_until_said(t, hold, said, argv, opts)
  local proc = shell.spawn(argv, opts)
  t:defer(function() proc:stop() end)
  -- Not said within the bound: let go anyway, so the caller's own assertion shows what was said instead.
  pcall(prova.retry, function() return proc:output():find(said, 1, true) ~= nil end, { timeout = "60s", every = "50ms" })
  hold.release()
  return proc:wait(), proc:output()
end

return M
