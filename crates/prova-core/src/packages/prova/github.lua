-- prova.github — read GitHub from a condition: is this issue fixed in a release yet, is a newer
-- release out than the one we pin, has that pull request merged. `local github = require("prova.github")`.
--
-- Shaped for reminders (`prova learn reminders`): each builder returns a ready-made `when`, falsy
-- while the world holds still and a "why" string once it moves. Not a client for GitHub's whole
-- API: `github.api(path)` reads anything else, and the builders are built on it.
--
-- Pure Lua over `http` and `semver` (prova's "a recipe, not a primitive"). It reads
-- GITHUB_API_URL (GitHub Actions sets it; GitHub Enterprise and tests point it elsewhere) and
-- GITHUB_TOKEN or GH_TOKEN, which lifts the 60-an-hour anonymous limit and reaches private repos.

-- By their canonical names: a suite chooses its own ambient globals (`[globals] inject`), and a run with no manifest has
-- none, so a bundled package never reads one.
local http, json = prova.http, prova.json

local M = {}

local function base()
  return (os.getenv("GITHUB_API_URL") or "https://api.github.com"):gsub("/+$", "")
end

local function token()
  local t = os.getenv("GITHUB_TOKEN") or os.getenv("GH_TOKEN")
  if t and t ~= "" then return t end
end

--- GET one API path ("repos/o/r/issues/8") and decode it. A refusal raises, naming the fix.
function M.api(path)
  local headers = { Accept = "application/vnd.github+json" }
  local tok = token()
  if tok then headers.Authorization = "Bearer " .. tok end
  local r = http.get(base() .. "/" .. path:gsub("^/+", ""), { headers = headers })
  if r.status == 200 then return r:json() end
  local hint = ""
  if (r.status == 403 or r.status == 429) and not tok then
    hint = ": rate-limited without a token; set GITHUB_TOKEN"
  elseif r.status == 404 and not tok then
    hint = ": not found, or private; set GITHUB_TOKEN if it is private"
  end
  error("github: " .. path .. " answered " .. r.status .. hint, 0)
end

-- "owner/repo#8" → "owner/repo", 8
local function ref(s)
  local repo, n = tostring(s):match("^([%w%-%._]+/[%w%-%._]+)#(%d+)$")
  if not repo then error("github: expected \"owner/repo#N\", got " .. tostring(s), 0) end
  return repo, tonumber(n)
end

local function check_repo(repo)
  if not tostring(repo):match("^[%w%-%._]+/[%w%-%._]+$") then
    error("github: expected \"owner/repo\", got " .. tostring(repo), 0)
  end
  return repo
end

--- An issue or pull request by "owner/repo#N".
function M.issue(s)
  local repo, n = ref(s)
  return M.api("repos/" .. repo .. "/issues/" .. n)
end

--- The latest published release (not a draft or pre-release) of "owner/repo".
function M.latest_release(repo)
  return M.api("repos/" .. check_repo(repo) .. "/releases/latest")
end

--- Does `tag` contain commit `sha`? (GitHub's compare: the commit is behind the tag, or is it.)
function M.contains(repo, tag, sha)
  local c = M.api("repos/" .. check_repo(repo) .. "/compare/" .. tag .. "..." .. sha)
  return c.status == "behind" or c.status == "identical"
end

-- Every item of a paged list, in order. Bounded: GitHub serves a list up to page 30 (3000 items);
-- past that it refuses, so a page still full there is said, never looped on.
local PAGES = 30

local function all_pages(path)
  local items = {}
  for page = 1, PAGES do
    local batch = M.api(path .. "?per_page=100&page=" .. page)
    for _, x in ipairs(batch) do items[#items + 1] = x end
    if #batch < 100 then return items end
  end
  error("github: " .. path .. " has more than " .. PAGES * 100 .. " entries; it can't be read whole", 0)
end

-- The commit that closed an issue: the last "closed" event that names one, across every page of
-- events, so a reopen and a later close are both seen.
local function closing_commit(repo, n)
  local sha
  for _, e in ipairs(all_pages("repos/" .. repo .. "/issues/" .. n .. "/events")) do
    if e.event == "closed" then sha = e.commit_id end
  end
  return sha
end

-- Like M.contains, but a commit the repository doesn't have (a fork's, or another repository's
-- "Fixes owner/repo#N") answers nil instead of raising: compare can't place it in a tag.
local function contains_or_unknown(repo, tag, sha)
  local ok, result = pcall(M.contains, repo, tag, sha)
  if ok then return result, nil end
  if tostring(result):match(" answered 404") then return nil, tostring(result) end
  error(result, 0)
end

--- Due once the issue or PR is closed: "owner/repo#8 closed (completed)".
function M.closed(s)
  ref(s)
  return function()
    local i = M.issue(s)
    return i.state == "closed" and (s .. " closed (" .. (i.state_reason or "merged or closed") .. ")")
  end
end

--- Due once the pull request "owner/repo#N" has merged.
function M.merged(s)
  local repo, n = ref(s)
  return function()
    local pr = M.api("repos/" .. repo .. "/pulls/" .. n)
    return pr.merged_at ~= nil and pr.merged_at ~= json.null and (s .. " merged")
  end
end

--- Due once the pull request "owner/repo#N" is approved: some reviewer's latest review approves
--- and no reviewer's latest review requests changes (a dismissed review counts for neither). A
--- merged or closed PR is due too, saying so, since there is nothing left to approve.
function M.approved(s)
  local repo, n = ref(s)
  return function()
    local pr = M.api("repos/" .. repo .. "/pulls/" .. n)
    if pr.state == "closed" then
      local merged = pr.merged_at ~= nil and pr.merged_at ~= json.null
      return s .. (merged and " merged" or " was closed unmerged")
    end
    local latest = {}
    for _, r in ipairs(all_pages("repos/" .. repo .. "/pulls/" .. n .. "/reviews")) do
      local who = r.user and r.user.login
      if who and r.state ~= "COMMENTED" and r.state ~= "PENDING" then latest[who] = r end
    end
    -- GitHub keeps an approval across pushes unless branch protection dismisses stale reviews, so
    -- an approval of an earlier head is said as one, never read as the current head's (E m/81624).
    local head = pr.head and pr.head.sha
    local current, earlier = {}, {}
    for who, r in pairs(latest) do
      if r.state == "CHANGES_REQUESTED" then return false end
      if r.state == "APPROVED" then
        local stale = head ~= nil and r.commit_id ~= nil and r.commit_id ~= head
        local list = stale and earlier or current
        list[#list + 1] = who
      end
    end
    table.sort(current)
    table.sort(earlier)
    if #current > 0 then
      local also = #earlier > 0 and ("; " .. table.concat(earlier, ", ") .. " approved an earlier head") or ""
      return s .. " approved by " .. table.concat(current, ", ") .. also
    end
    -- An approval only of an earlier head keeps it watching: a lane that acts on DUE would
    -- otherwise act on a head no one reviewed (H m/81677). The next approval of this head fires it.
    return false
  end
end

--- Due once a published release carries the fix for "owner/repo#N": the latest release's tag
--- contains the commit that closed it. Also due if it was closed as not planned. An issue closed
--- by hand, with no commit, or by a commit outside the repository (a fork's, or another
--- repository's "Fixes owner/repo#N"), can't be placed in a release, so it says that instead.
function M.fixed(s)
  local repo, n = ref(s)
  return function()
    local i = M.issue(s)
    if i.state ~= "closed" then return false end
    if i.state_reason == "not_planned" then return s .. " was closed as not planned" end
    local sha = closing_commit(repo, n)
    if not sha or sha == json.null then
      return s .. " was closed with no commit: check which release carries it"
    end
    local rel = M.latest_release(repo)
    local carried, why = contains_or_unknown(repo, rel.tag_name, sha)
    if carried == nil then
      -- A 404 is usually a commit from another repository, but a deleted tag or a private
      -- repository read without a token answers the same: GitHub's own words tell them apart.
      return s .. " was closed by a commit " .. rel.tag_name .. " can't be compared with (" .. why
        .. "); likely outside " .. repo .. ": check which release carries it"
    end
    return carried and (s .. " is fixed in " .. rel.tag_name)
  end
end

--- Due once "owner/repo"'s latest release is newer than `version`: "v0.30.22 is out (you have v0.30.18)".
--- `version` is a string, or a function returning one (read your pin where it lives).
function M.released_after(repo, version)
  check_repo(repo)
  return function()
    local mine = type(version) == "function" and version() or version
    local latest = M.latest_release(repo).tag_name
    return semver.gt(latest, mine) and (latest .. " is out (you have " .. tostring(mine) .. ")")
  end
end

return M
