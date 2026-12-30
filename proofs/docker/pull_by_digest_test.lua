--- An image pinned by digest is pulled as `docker pull` pulls it: the name with no tag, and the digest
--- where a tag would go. Docker refuses anything else as an "invalid reference format", and only on a
--- host that lacks the image, so a cached one hides it.

--- A stand-in daemon that holds no image. It writes down each pull's name and tag, then refuses it.
local STUB = [=[
import http.server, json, socketserver, sys, urllib.parse

class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def address_string(self):
        return "stub"
    def log_message(self, *a):
        pass
    def send(self, code, body, ctype="application/json"):
        data = body.encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
    def do_GET(self):
        p = urllib.parse.urlparse(self.path).path
        if p.endswith("/_ping"):
            return self.send(200, "OK", "text/plain")
        if p.endswith("/version"):
            return self.send(200, json.dumps({"ApiVersion": "1.43", "MinAPIVersion": "1.12", "Version": "24.0.0", "Os": "linux", "Arch": "amd64"}))
        return self.send(404, json.dumps({"message": "No such image"}))
    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        if n:
            self.rfile.read(n)
        u = urllib.parse.urlparse(self.path)
        q = urllib.parse.parse_qs(u.query)
        if u.path.endswith("/images/create"):
            with open(sys.argv[2], "a") as f:
                f.write(q.get("fromImage", [""])[0] + " | " + q.get("tag", [""])[0] + "\n")
        return self.send(404, json.dumps({"message": "the stub holds no image"}))

class S(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True

S(sys.argv[1], H).serve_forever()
]=]

local HEX = string.rep("ab12", 16)

prova.group("a pull, asked of a stand-in daemon", { requires = { "python3", "unix" } }, function(g)
  g:test_each("a pull asks the daemon for: {why}", {
    { why = "a name and a digest", image = "rustfs/rustfs@sha256:" .. HEX, asks = "rustfs/rustfs | sha256:" .. HEX },
    { why = "a digest, not the tag beside it", image = "rustfs/rustfs:1.0@sha256:" .. HEX,
      asks = "rustfs/rustfs | sha256:" .. HEX },
    { why = "a digest at a registry with a port", image = "localhost:5000/redis@sha256:" .. HEX,
      asks = "localhost:5000/redis | sha256:" .. HEX },
    { why = "a digest beside a tag, at a registry with a port", image = "localhost:5000/redis:7@sha256:" .. HEX,
      asks = "localhost:5000/redis | sha256:" .. HEX },
    { why = "a tag", image = "redis:7-alpine", asks = "redis | 7-alpine" },
    { why = "latest, when no tag is named", image = "localhost:5000/redis", asks = "localhost:5000/redis | latest" },
  }, function(t, c)
    local dir = t:tempdir()
    fs.write(dir .. "/stub.py", STUB)
    local sock = string.format("/tmp/prova-dpull-%d-%06d.sock", os.time(), math.random(0, 999999))
    local proc = shell.spawn({ "python3", dir .. "/stub.py", sock, dir .. "/asked" })
    t:defer(function()
      proc:stop()
      if fs.exists(sock) then fs.remove_all(sock) end
    end)
    prova.retry(function() return fs.exists(sock) end,
      { timeout = "10s", every = "100ms", message = "the stub daemon never listened" })
    local r = shell.run({ prova.bin, "eval", string.format("docker.run({ image = %q })", c.image) },
      { merge_stderr = true, timeout = "60s", env = { DOCKER_HOST = "unix://" .. sock, DOCKER_CONTEXT = "" } })
    t:expect(fs.exists(dir .. "/asked"), "the daemon was asked to pull:\n" .. r.stdout):equals(true)
    t:expect((fs.read(dir .. "/asked"):gsub("%s+$", "")), r.stdout):equals(c.asks)
  end)
end)

-- The real daemon, pulling from this test's own registry: its random port makes the reference one no other
-- run holds, so taking the image off the host, which a pull needs, takes it from nobody.
prova.test("an image the host lacks is pulled by its digest and run", { requires = { "docker" }, timeout = "3m" }, function(t)
  local function docker_cli(...)
    return shell.run({ "docker", ... }, { merge_stderr = true, timeout = "60s" })
  end
  local registry = t:manage(docker.run({ image = "registry:2", ports = { 5000 }, wait = { port = 5000, timeout = "60s" } }))
  local port = registry:host_port(5000)
  http.wait_for("http://127.0.0.1:" .. port .. "/v2/", { status = 200, timeout = "30s" })
  local name = "localhost:" .. port .. "/probe"
  local tagged = name .. ":1"
  t:defer(function() docker_cli("image", "rm", "--force", tagged) end)
  t:expect(docker_cli("tag", "registry:2", tagged).code):equals(0)
  local pushed = docker_cli("push", tagged)
  local digest = pushed.stdout:match("digest: (sha256:%x+)")
  t:expect(digest, "the push says its digest:\n" .. pushed.stdout):never():is_nil()
  docker_cli("image", "rm", "--force", tagged)

  for _, image in ipairs({ name .. "@" .. digest, tagged .. "@" .. digest }) do
    t:defer(function() docker_cli("image", "rm", "--force", image) end)
    t:expect(docker_cli("image", "inspect", image).code, image .. " is off the host"):never():equals(0)
    local r = shell.run({ prova.bin, "eval", string.format(
      'local c = docker.run({ image = %q }); io.write("RAN"); c:stop()', image) },
      { merge_stderr = true, timeout = "90s" })
    t:expect(r.stdout, image):contains("RAN")
    docker_cli("image", "rm", "--force", image)
  end
end)
