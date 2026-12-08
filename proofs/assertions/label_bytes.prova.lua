-- What a proof hands prova only to report — an `expect` label, a `skip` reason — is reported as it can be, never a
-- reason the proof fails. A label built from a byte slice of a tool's output (`out:sub(-2000)`) can start inside a
-- multibyte glyph (swift test's ✔ and ✘), and prova refused it as invalid UTF-8, failing a passing proof by where the
-- cut happened to land: anemnez-product-archetype's gate c9a0012d4124, "bad argument #3 to `Ctx.expect`" (E, 12-08).
-- Driven through prova.bin, the subject, never the conducting binary.

--- A suite at `dir` holding `body`, run by the subject; its result.
local function run_suite(t, body)
	local dir = t:tempdir()
	fs.write(dir .. "/bytes.prova.lua", body)
	return shell.run({ prova.bin, dir .. "/bytes.prova.lua" }, { cwd = dir, merge_stderr = true, timeout = "60s" })
end

-- A glyph cut after its first byte: what `("✔ ok"):sub(2)` leaves, built without spelling invalid bytes in this file.
local CUT = [[local cut = ("\226\156\148 ok"):sub(2)]]

prova.test("a label or skip reason cut inside a multibyte glyph never fails the proof", {
	proves = "t:expect's label and t:skip's reason are taken as bytes and reported lossily, so a passing proof passes "
		.. "and a skip skips whatever bytes its message carries",
}, function(t)
	local r = run_suite(t, CUT .. [[

prova.test("a cut label on a passing expect", function(t)
	t:expect(1, "tail: " .. cut):equals(1)
end)
prova.test("a cut skip reason", function(t)
	t:skip("host: " .. cut)
end)
]])
	t:expect(r.code, "the suite passes: " .. r.stdout):equals(0)
	t:expect(r.stdout):contains("1 passed")
	t:expect(r.stdout):contains("1 skipped")
	t:expect(r.stdout, "never the conversion error"):never():contains("invalid utf-8")
end)

prova.test("a failing expect with a cut label reports its label, never the conversion error", {
	proves = "the failure a cut label carries is the assertion's, with the label's readable part, so the author reads "
		.. "what failed rather than prova's complaint about the label's bytes",
}, function(t)
	local r = run_suite(t, CUT .. [[

prova.test("a cut label on a failing expect", function(t)
	t:expect(1, "the build said: " .. cut):equals(2)
end)
]])
	t:expect(r.code, "the suite fails, as its expect does"):never():equals(0)
	t:expect(r.stdout):contains("the build said:")
	t:expect(r.stdout):contains("1 failed")
	t:expect(r.stdout, "never the conversion error"):never():contains("invalid utf-8")
end)
