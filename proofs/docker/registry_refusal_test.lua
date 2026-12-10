--- A registry's refusal is the host's (docs/design/gate-signals.md#registry-refusal-is-infra), seen
--- through a stand-in Docker daemon on a unix socket that answers each image's pull as a registry
--- would refuse it. No real registry or daemon is touched.

local CLAIM = "docs/design/gate-signals.md#registry-refusal-is-infra"

local STUB = [=[
import http.server, json, os, socketserver, sys, urllib.parse

RATE = "error from registry: You have reached your unauthenticated pull rate limit. https://www.docker.com/increase-rate-limit"
STREAM = "toomanyrequests: You have reached your pull rate limit. You may increase the limit by authenticating."
NOHOST = 'Get "https://registry-1.docker.io/v2/": dial tcp: lookup registry-1.docker.io: no such host'
MISSING = "pull access denied for missing, repository does not exist or may require 'docker login'"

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
    def do_HEAD(self):
        self.send(200, "")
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
        image = urllib.parse.parse_qs(u.query).get("fromImage", [""])[0]
        if u.path.endswith("/images/create"):
            if image.endswith("ratelimited"):
                return self.send(500, json.dumps({"message": RATE}))
            if image.endswith("streamlimited"):
                lines = [json.dumps({"status": "Pulling from library/streamlimited"}),
                         json.dumps({"errorDetail": {"message": STREAM}, "error": STREAM})]
                return self.send(200, "\r\n".join(lines) + "\r\n")
            if image.endswith("nohost"):
                return self.send(500, json.dumps({"message": NOHOST}))
            if image.endswith("missing"):
                return self.send(404, json.dumps({"message": MISSING}))
        return self.send(500, json.dumps({"message": "the stub knows no " + u.path}))

class S(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True

path = sys.argv[1]
if os.path.exists(path):
    os.unlink(path)
S(path, H).serve_forever()
]=]

--- A stand-in daemon for this test: its socket under /tmp (a unix socket path is short-limited),
--- removed with the process when the test ends.
local function stub_daemon(t)
  local dir = t:tempdir()
  fs.write(dir .. "/stub.py", STUB)
  local sock = string.format("/tmp/prova-dstub-%d-%06d.sock", os.time(), math.random(0, 999999))
  local proc = shell.spawn({ "python3", dir .. "/stub.py", sock })
  t:defer(function()
    proc:stop()
    if fs.exists(sock) then fs.remove_all(sock) end
  end)
  prova.retry(function() return fs.exists(sock) end, { timeout = "10s", every = "100ms", message = "the stub daemon never listened" })
  return sock
end

--- A package whose one proof runs `image`, run against the stub; returns the run and its failure.
local function run_image(t, sock, image)
  local root = t:tempdir()
  fs.mkdir(root .. "/proofs")
  fs.write(root .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(root .. "/proofs/pull_test.lua", string.format(
    'prova.test("pulls", function(t) docker.run({ image = %q }) end)\n', image))
  local r = shell.run({ prova.bin }, { cwd = root, merge_stderr = true, timeout = "120s",
    env = { DOCKER_HOST = "unix://" .. sock, DOCKER_CONTEXT = "", GITHUB_EVENT_NAME = "", GITHUB_SHA = "" } })
  local rec = json.decode(fs.read(root .. "/.prova/var/last-run.json"))
  return r, rec.failures["pull_test › pulls"]
end

prova.test("a pull the registry refuses for rate, or never reaches, fails as infra", {
  requires = { "python3", "unix" },
  covers = CLAIM,
}, function(t)
  local sock = stub_daemon(t)
  for image, words in pairs({
    ["example/ratelimited:1"] = "pull rate limit",
    ["example/streamlimited:1"] = "toomanyrequests",
    ["example/nohost:1"] = "no such host",
  }) do
    local r, f = run_image(t, sock, image)
    t:expect(f, image .. ": a failure is recorded:\n" .. r.stdout):never():is_nil()
    t:expect(f.cause, image .. ": " .. f.message):equals("infra")
    t:expect(f.infra_kind, image):equals("registry-refused")
    t:expect(f.message, image .. ": names the image"):contains(image)
    t:expect(f.message, image .. ": and the registry's words"):contains(words)
    t:expect(r.code, image .. ": infra-only exits 2:\n" .. r.stdout):equals(2)
  end
end)

prova.test("a registry that answered not found stays red", {
  requires = { "python3", "unix" },
  covers = CLAIM,
}, function(t)
  local sock = stub_daemon(t)
  local r, f = run_image(t, sock, "example/missing:1")
  t:expect(f, r.stdout):never():is_nil()
  t:expect(f.cause, f.message):is_nil()
  t:expect(f.message):contains("repository does not exist")
  t:expect(r.code, r.stdout):equals(1)
end)
