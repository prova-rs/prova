-- Every git a run starts copies no sample hooks into a new repository. fseventsd keeps each distinct path it is told
-- of, and a suite that makes a repository per case paid about 18 template paths on each (MB16, 2027-01-01: 15% of one
-- sweep's new paths). A run hands its children GIT_TEMPLATE_DIR, empty hooks/ and info/ alone; a caller's wins.

-- What a `git init` of `repo`, run by a child of the subject, left in its .git: each path under it, one per line.
local function init_under(t, repo, opts)
  local code = ([[
local r = shell.run({ "git", "init", "-q", %q })
if r.code ~= 0 then return "init failed: " .. r.stderr end
return shell.run({ "sh", "-c", "cd \"$1\"/.git && find . | sort", "sh", %q }).stdout
]]):format(repo, repo)
  local env = { XDG_CACHE_HOME = t:tempdir("git-template-cache") }
  for k, v in pairs(opts.env or {}) do
    env[k] = v
  end
  return shell.run({ prova.bin, "eval", code }, { env = env, unset = opts.unset, timeout = "60s" })
end

prova.test("a run's git copies no sample hooks into a new repository", {
  proves = "a child's git init gets empty hooks/ and info/ directories and no sample hook, description or exclude file, so a suite that makes a repository per case tells fseventsd of none of them",
}, function(t)
  local r = init_under(t, t:tempdir("repo"), { unset = { "GIT_TEMPLATE_DIR" } })
  t:expect(r.code, r.stderr):equals(0)
  t:expect(r.stdout, "hooks is there, for a suite that writes a hook into it"):contains("./hooks\n")
  t:expect(r.stdout, "info is there"):contains("./info\n")
  t:expect(r.stdout:find(".sample", 1, true), "no sample hook:\n" .. r.stdout):is_nil()
  t:expect(r.stdout:find("./description", 1, true), "no description:\n" .. r.stdout):is_nil()
  t:expect(r.stdout:find("./info/exclude", 1, true), "no exclude:\n" .. r.stdout):is_nil()
end)

prova.test("a template the caller names is theirs", {
  proves = "a GIT_TEMPLATE_DIR the caller set reaches the run's children as it was, so a suite that wants git's own template, or one of its own, keeps it",
}, function(t)
  local theirs = t:tempdir("their-template")
  fs.write(theirs .. "/hooks/pre-commit", "#!/bin/sh\n")
  local r = init_under(t, t:tempdir("repo"), { env = { GIT_TEMPLATE_DIR = theirs } })
  t:expect(r.code, r.stderr):equals(0)
  t:expect(r.stdout, "their hook was copied"):contains("./hooks/pre-commit\n")
end)
