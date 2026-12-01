-- PROOF (readiness timeout is infra) — a container that is RUNNING but never ready within its bound
-- is the environment's answer, not the code's: Docker answered, but the host did not bring the
-- container up in time (a loaded daemon is the usual cause). House rule 5: an external dependency not
-- answering is Unclear/infra, never a red. So `docker.run`'s timeout raises prova's typed infra cause
-- (`prova.infra`'s error, kind "docker-not-ready"), and the node reads `cause = "infra"` by value.
--
-- The leaves are NOT pcall'd: the outcome under proof is the node's own. The harness
-- (tests/docker_not_ready_infra.rs) asserts what each node finished as.
--
-- Run standalone: prova crates/prova-core/testdata/docker_not_ready_infra.lua   (requires docker)

local function image_local(image)
  shell.run({ "docker", "pull", "-q", image }, { check = true, timeout = "300s" })
end

prova.test("never ready within its bound", { requires = { "docker" } }, function(t)
  image_local("alpine:3.20")
  -- Running and healthy, but nothing ever binds the port: the shape of a starter the host did not
  -- bring up in time, held indefinitely so the outcome is deterministic.
  t:manage(docker.run{
    image = "alpine:3.20",
    command = { "sh", "-c", "echo 'still starting'; sleep 120" },
    ports = { 8080 },
    wait = { port = 8080, timeout = "3s", every = "250ms" },
  })
end)

prova.test("readies within its bound", { requires = { "docker" } }, function(t)
  image_local("alpine:3.20")
  local c = t:manage(docker.run{
    image = "alpine:3.20",
    command = { "sh", "-c", "echo up; sleep 120" },
    wait = { log = "up", timeout = "30s" },
  })
  t:expect(c.id):matches("%w")
end)
