--- A finished node says its tags in the JSON stream: the leaf's effective tags, its groups' and then its own, as
--- `--tags` selects by them. A reader of the stream counts a passed row by its tag without re-reading the source: the
--- gold run's `claim:<id>` rows (D m/80582). A flow's step carries its flow's tags and its own, and a node with no
--- tags says an empty list, never nothing.

prova.test("node_finished carries each leaf's effective tags, its groups' and its own", {
	proves = "the JSON stream's node_finished names the leaf's tags as selection reads them (D m/80582: claim:<id> counted from a render's run)",
}, function(t)
	local proj = t:tempdir() .. "/pkg"
	fs.mkdir(proj .. "/proofs")
	fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
	fs.write(proj .. "/proofs/tagged_test.lua", [[
prova.group("served", { tags = { "day-one" } }, function(g)
	g:test("a second serve is refused", { tags = { "claim:core/instance-lock" } }, function(t) t:expect(1):equals(1) end)
end)
prova.test("untagged", function(t) t:expect(1):equals(1) end)
prova.flow("a flow", { tags = { "claim:core/manifest-true" } }, function(f)
	f:step("first", { tags = { "step-own" } }, function(t) t:expect(1):equals(1) end)
end)
]])
	local r = shell.run({ prova.bin, "--format", "json" }, { cwd = proj, timeout = "120s" })
	t:expect(r.code, "the nested run: " .. r.stderr):equals(0)
	local by = {}
	for line in r.stdout:gmatch("[^\n]+") do
		local ok, e = pcall(json.decode, line)
		if ok and type(e) == "table" and e.type == "node_finished" then
			by[e.path] = e
		end
	end
	local function tags(path)
		local e = by[path]
		t:expect(e ~= nil, "a node_finished for " .. path):is_true()
		return table.concat((e and e.tags) or { "<absent>" }, ",")
	end
	t:expect(tags("served › a second serve is refused"), "its group's, then its own"):equals("day-one,claim:core/instance-lock")
	t:expect(tags("untagged"), "none, said as an empty list"):equals("")
	t:expect(tags("a flow › first"), "its flow's, then the step's own"):equals("claim:core/manifest-true,step-own")
end)
