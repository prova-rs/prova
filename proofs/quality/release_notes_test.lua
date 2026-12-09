--- scripts/release-notes.sh: a release's notes are its commits since the last tag, and the issues
--- those commits close are listed and named for the release to comment on. Proven over a fixture
--- repository, run the way the release workflow runs it.

local SCRIPT = prova.root .. "/scripts/release-notes.sh"

local function repo(t, messages)
  local dir = t:tempdir() .. "/repo"
  fs.mkdir(dir)
  -- The host's global and system git config (commit.gpgsign, tag.gpgSign) must not reach the fixture.
  local function git(args)
    return shell.run("GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git " .. args, { cwd = dir, merge_stderr = true })
  end
  git("init -q -b main")
  git("-c user.name=p -c user.email=p@example.invalid commit -q --allow-empty -m 'Release 1.0.0: before'")
  git("tag v1.0.0")
  for i, m in ipairs(messages) do
    fs.write(dir .. "/msg" .. i, m)
    git("-c user.name=p -c user.email=p@example.invalid commit -q --allow-empty -F msg" .. i)
  end
  git("-c user.name=p -c user.email=p@example.invalid commit -q --allow-empty -m 'Release 1.0.1: after'")
  git("tag v1.0.1")
  return dir
end

local MESSAGES = {
  "attest reads several records\n\nFixes #8",
  "a docs change with no issue",
  "windows paths\n\ncloses #6, and resolved #2 too",
  "mentions #9 without closing it, and a prefix #10 is no fix either",
}

prova.test("the notes list each change since the last tag and the issues it fixes", function(t)
  local dir = repo(t, MESSAGES)
  local r = shell.run(SCRIPT .. " v1.0.0 v1.0.1", { cwd = dir, merge_stderr = true })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):contains("- attest reads several records (")
  t:expect(r.stdout):contains("- a docs change with no issue (")
  t:expect(r.stdout, "the release commits are not changes"):never():contains("Release 1.0")
  t:expect(r.stdout):contains("## Issues fixed\n\n- #2\n- #6\n- #8\n")
end)

prova.test("--issues names only the issues a closing keyword names", function(t)
  local dir = repo(t, MESSAGES)
  local r = shell.run(SCRIPT .. " v1.0.0 v1.0.1 --issues", { cwd = dir, merge_stderr = true })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "a bare mention (#9) is not a fix"):equals("2\n6\n8\n")
end)

prova.test("a release that closes no issue says nothing about issues", function(t)
  local dir = repo(t, { "a docs change with no issue" })
  local r = shell.run(SCRIPT .. " v1.0.0 v1.0.1", { cwd = dir, merge_stderr = true })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout):never():contains("Issues fixed")
  t:expect(shell.run(SCRIPT .. " v1.0.0 v1.0.1 --issues", { cwd = dir }).stdout):equals("")
end)
