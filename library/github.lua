---@meta prova.github
-- `require("prova.github")` — read GitHub from a condition. Each builder returns a ready-made
-- reminder `when` (`prova learn reminders`): falsy while the world holds still, a "why" once it
-- moves. Reads GITHUB_API_URL (default https://api.github.com) and GITHUB_TOKEN or GH_TOKEN (lifts
-- the 60-an-hour anonymous limit; reaches private repositories). Declare `requires = { "network" }`
-- on the reminder.

---@class prova.github
local github = {}

--- Due once a published release carries the fix for "owner/repo#N": the latest release's tag
--- contains the commit that closed it. Also due, saying so, if it was closed as not planned,
--- with no commit, or by a commit outside the repository (a fork's, or a cross-repository fix).
---@param ref string   # "owner/repo#N"
---@return fun(): string|false
function github.fixed(ref) end

--- Due once the issue or pull request "owner/repo#N" is closed.
---@param ref string
---@return fun(): string|false
function github.closed(ref) end

--- Due once the pull request "owner/repo#N" is approved: a reviewer's latest review approves and
--- none requests changes, on the PR's current head. An approval only of an earlier head keeps it
--- watching; beside a current one, it is named as earlier. A merged or closed PR is due, saying which.
---@param ref string
---@return fun(): string|false
function github.approved(ref) end

--- Due once the pull request "owner/repo#N" has merged.
---@param ref string
---@return fun(): string|false
function github.merged(ref) end

--- Due once "owner/repo"'s latest release is newer than `version` (compared with `semver`).
--- `version` may be a function returning it, to read a pin where it lives.
---@param repo string
---@param version string|fun(): string
---@return fun(): string|false
function github.released_after(repo, version) end

--- GET one API path ("repos/o/r/issues/8") and decode it. Raises on any status but 200, naming the
--- fix (a token, when rate-limited or not found without one).
---@param path string
---@return table
function github.api(path) end

--- An issue or pull request by "owner/repo#N".
---@param ref string
---@return table
function github.issue(ref) end

--- The latest published release of "owner/repo".
---@param repo string
---@return table
function github.latest_release(repo) end

--- Whether tag `tag` of "owner/repo" contains commit `sha`.
---@param repo string
---@param tag string
---@param sha string
---@return boolean
function github.contains(repo, tag, sha) end

return github
