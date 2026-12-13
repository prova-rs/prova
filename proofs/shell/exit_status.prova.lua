--- A process's exit code is the same however the proof learned that it ended.
---
--- A boot wait polls `proc:running()` so that a daemon dying at its start fails at once. That poll is
--- also what reaps the process, and its status went with it: `proc:wait()` then answered nil, which its
--- own doc says means a signal. So the one wait that could say how a daemon died said the wrong thing.
---
--- The subject is `prova.bin`: called directly here, `shell.spawn` would exercise the conducting binary.

--- Spawn `sh -c script` in the subject, poll `running()` until it is false, and answer what `wait()` says, twice.
local function polled_out(script)
  local r = shell.run({ prova.bin, "eval", ([[
    local proc = shell.spawn({ "sh", "-c", %q })
    prova.retry(function() return not proc:running() end, { timeout = "20s", every = "20ms" })
    io.write("said " .. tostring(proc:wait()) .. " then " .. tostring(proc:wait()))
  ]]):format(script) }, { merge_stderr = true, timeout = "60s" })
  return r.stdout
end

prova.test("wait answers the exit code running() saw", {
  requires = { "sh" },
}, function(t)
  t:expect(polled_out("exit 3"), "a failure's code, asked twice"):contains("said 3 then 3")
  t:expect(polled_out("exit 0"), "a success is 0, never nil"):contains("said 0 then 0")
end)

prova.test("wait answers nil for a process a signal ended", {
  requires = { "unix" },
}, function(t)
  t:expect(polled_out("kill -9 $$"), "no exit code to give"):contains("said nil then nil")
end)
