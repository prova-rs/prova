--- net.cidr (docs/design/api.md#net-cidr), reached through prova.bin so the build under test is
--- the one judged, never the conducting binary.

local COVER = "docs/design/api.md#net-cidr"

local function eval(code)
  local r = shell.run({ prova.bin, "eval", code }, { timeout = "60s" })
  return r, r:ok() and json.decode(r.stdout) or nil
end

prova.test("net.cidr parses an address or a block, masks host bits, and names its parts", { covers = COVER }, function(t)
  local r, v = eval([[
    local a, b, h = net.cidr("10.1.2.3/8"), net.cidr("2001:db8::1/32"), net.cidr("100.94.224.191")
    return { tostring(a), a.network, a.bits, a.version, a.prefix, tostring(b), b.version, tostring(h),
      net.cidr("10.0.0.0/8") == a, net.cidr("10.0.0.0/9") == a }
  ]])
  t:expect(r.code, r.stderr):equals(0)
  t:expect(v):equals({ "10.0.0.0/8", "10.0.0.0", 8, 4, "10.0.0.0/8", "2001:db8::/32", 6, "100.94.224.191/32", true, false })
end)

prova.test("contains and overlaps hold within a family and never across", { covers = COVER }, function(t)
  local r, v = eval([[
    local tail = net.cidr("100.94.224.0/19")
    return {
      tail:contains("100.94.224.191"), tail:contains("100.94.192.1"),
      net.cidr("10.0.0.0/8"):contains("10.2.0.0/16"), net.cidr("10.2.0.0/16"):contains("10.0.0.0/8"),
      net.cidr("fd00::/8"):contains("fd12:3456::1"), net.cidr("0.0.0.0/0"):contains("::1"),
      net.cidr("10.0.0.0/8"):overlaps(net.cidr("10.2.0.0/16")), net.cidr("10.0.0.0/16"):overlaps("10.1.0.0/16"),
      net.cidr("0.0.0.0/0"):overlaps("::/0"),
    }
  ]])
  t:expect(r.code, r.stderr):equals(0)
  t:expect(v):equals({ true, false, true, false, true, false, true, false, false })
end)

prova.test("a malformed address or prefix raises, naming net.cidr", { covers = COVER }, function(t)
  for _, bad in ipairs({ "not-an-ip", "10.0.0.0/33", "::/129", "10.0.0/8" }) do
    local r = eval(string.format("return net.cidr(%q)", bad))
    t:expect(r.code, bad):never():equals(0)
    t:expect(r.stderr .. r.stdout, bad):contains("net.cidr: ")
  end
  local r = eval([[return net.cidr("10.0.0.0/8"):contains(42)]])
  t:expect(r.code):never():equals(0)
  t:expect(r.stderr .. r.stdout):contains("contains takes an address, a CIDR or a net.cidr")
end)
