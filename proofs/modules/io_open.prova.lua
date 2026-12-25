-- io.open is taken again when an open is interrupted (EINTR): on macOS a proof that spawned
-- children read red "Interrupted system call" from a bare io.open. The retry is unit-proven
-- (modules::io_retry: an open can't be interrupted on demand); this proves the subject's io.open,
-- where a proof reaches it, still opens, writes and refuses as Lua's own does.
prova.test("io.open, taken again on EINTR, opens, writes and refuses as Lua's own", function(t)
	local code = [[
local p = os.tmpname()
local f = assert(io.open(p, "w"))
f:write("{}")
f:close()
local back = io.open(p):read("a")
os.remove(p)
local none, _, errno = io.open(p .. "/x")
local _, bad = pcall(io.open, p, "q")
io.write(back, " ", tostring(none), " ", tostring(errno), " ", tostring(bad))
]]
	local r = shell.run({ prova.bin, "eval", code }, { merge_stderr = true, timeout = "30s" })
	t:expect(r.stdout, "the subject's io.open"):contains("{} nil 2 ")
	t:expect(r.stdout, "a bad mode is said as Lua says it"):contains("to 'open' (invalid mode)")
end)
