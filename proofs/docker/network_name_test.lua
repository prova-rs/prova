-- The name a network gets when its caller gives none. A run that was killed leaves its network behind, and the host
-- gives its pid to a later process, so a name made of the pid alone meets the old network and Docker refuses it.

prova.test("a network left by an earlier process of the same pid never stands in a run's way", {
  requires = { "docker", "sh" },
  timeout = "120s",
}, function(t)
  -- `exec` keeps the shell's pid, so the leftover is planted under the very pid prova then runs as.
  local r = shell.run({ "sh", "-c", [[
    docker network create "prova-net-$$-0" >/dev/null || exit 90
    echo "left=prova-net-$$-0"
    exec "$0" eval "$1"
  ]], prova.bin, [[
    local net = docker.network()
    local name = net.name
    net:stop()
    return "made=" .. name
  ]] }, { merge_stderr = true, timeout = "90s" })
  local left = r.stdout:match("left=(%S+)")
  t:expect(left, "the leftover was planted:\n" .. r.stdout):never():is_nil()
  shell.run({ "docker", "network", "rm", left }, { check = true })
  t:expect(r.code, "a run beside it makes its own:\n" .. r.stdout):equals(0)
  t:expect(r.stdout):contains("made=prova-net-")
end)
