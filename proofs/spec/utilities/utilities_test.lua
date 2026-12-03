--- base64 / hash / uuid / url — ten-line bindings each, sized here as the whole contract.

prova.test("base64 encodes and decodes, round-tripping binary-ish text", function(t)
  t:expect(base64.encode("prova")):equals("cHJvdmE=")
  t:expect(base64.decode("cHJvdmE=")):equals("prova")
end)

prova.test("hash.sha256 hex-digests the NIST vector", function(t)
  t:expect(hash.sha256("abc"))
    :equals("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
end)

prova.test("hash.hmac_sha256 is keyed and deterministic", function(t)
  local a = hash.hmac_sha256("key", "message")
  t:expect(a):has_length(64)
  t:expect(a):matches("^%x+$")
  t:expect(a):equals(hash.hmac_sha256("key", "message"))
  t:expect(a):never():equals(hash.hmac_sha256("other-key", "message"))
end)

prova.test("uuid.v4 emits distinct RFC-shaped ids", function(t)
  local id = uuid.v4()
  t:expect(id):has_length(36)
  t:expect(id):matches("^%x%x%x%x%x%x%x%x%-%x%x%x%x%-4%x%x%x%-%x%x%x%x%-%x%x%x%x%x%x%x%x%x%x%x%x$")
  t:expect(uuid.v4()):never():equals(id)
end)

prova.test("url.parse exposes the structured parts", function(t)
  local u = url.parse("https://example.com:8443/path?q=1")
  t:expect(u.scheme):equals("https")
  t:expect(u.host):equals("example.com")
  t:expect(u.port):equals(8443)
  t:expect(u.path):equals("/path")
  t:expect(u.query):equals("q=1")
end)

prova.test("url.encode percent-encodes a component", function(t)
  t:expect(url.encode("a b&c")):equals("a%20b%26c")
end)

-- ergon:E/prova-fs-binary-hash: a proof hashes a binary file's own bytes, as `shasum -a 256` does. Driven through
-- prova.bin, the binary under test. The file is real binary: invalid UTF-8 (fs.read refuses it) and past one 64 KiB
-- read, so a digest of only the first piece, or of text, is red.
prova.test("hash.sha256_file digests a binary file's bytes as shasum does", { requires = { "shasum" } }, function(t)
  local dir = t:tempdir()
  local file = dir .. "/bytes.bin"
  shell.run({ "sh", "-c", 'printf "\\377\\376\\000\\200" > "$1" && head -c 200000 /dev/urandom >> "$1"', "sh", file },
    { check = true })
  local want = shell.run({ "shasum", "-a", "256", file }, { check = true }).stdout:match("^(%x+)")
  local got = shell.run({ prova.bin, "eval", 'return hash.sha256_file(os.getenv("F"))' }, { env = { F = file } })
  t:expect(got.code, got.stderr):equals(0)
  t:expect((got.stdout:gsub("%s+$", ""))):equals(want)
end)

prova.test("hash.sha256_file refuses a missing file by its path", function(t)
  local missing = t:tempdir() .. "/no-such.bin"
  local got = shell.run({ prova.bin, "eval", 'return hash.sha256_file(os.getenv("F"))' }, { env = { F = missing } })
  t:expect(got.code):never():equals(0)
  t:expect(got.stderr):contains("hash.sha256_file")
  t:expect(got.stderr):contains("no-such.bin")
end)
