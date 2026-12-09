# reminders — obligations the world creates

A **proof guards the past; a reminder watches the future.** `prova.remind` states an obligation
whose *trigger* is a condition of the world and whose *discharge* is an act — project management,
not specification. Where a promise is an executable spec an agent implements, a reminder is a
tripwire: WATCHING while the world holds still, **DUE** the moment it moves — an upstream cuts the
release you wait on, a dependency drifts past your pin, a checklist's last real item graduates.

The condition is plain Lua over `shell`/`http`/`fs`: falsy is watching, truthy is due, and a string
becomes the report's "why". A worked one is under *Waiting on an upstream fix* below.

- The **message is the instruction** — what to DO when it fires, because the discharge is an
act, not an assertion. Nothing about a reminder graduates.
- The **standing** form (compare two observables: latest release vs your pin) silences itself when you act. The
  **one-shot** form ("v1 exists") stays due until you act and delete or rewrite it. One rule
covers both: a reminder is due whenever its condition holds. No latching, no event log.
- `requires = { "network" }` gates evaluation like a test's — but unmet means **UNEVALUATED**,
never WATCHING: a watcher that could not look must stay visibly disarmed.

## Two accounts, strictly separated

A reminder **looks like a test and is not one**: it never enters the tally, the selection,
`--promises`, or `burndown` (attention is not implementable work). The run headline stays the
evidence account; fired reminders add their own `N reminders due` section, and a WATCHING reminder
is silence. **DUE never fails a run by default** — the world moving is not a defect in the change
under test. A lane whose *job* is keeping the project current opts in with `heed` — either `heed =
true` (all DUE) or `heed = ["line-counts", "clippy"]` to heed only reminders matching a name or
tag (parity with test selection), so a profile heeds exactly the reminders its phase is about.
`[run]` or a profile; like `must_run`, it can only tighten (the union wins). `--heed` (all) or
`--heed=<selector>` promotes one invocation the same way. Give a reminder `tags = {...}` in its
opts to make it addressable by tag. (`heed_reminders = true` is still accepted as an alias for
`heed = true`.)

## Conditions over the ledger itself

The condition receives this run's account — evaluated **after** the proofs: `a.passed/failed/
skipped/promised`, `a.owed`, `a.duration_ms`, this run's `a.measurements[name]`, and the banked
`a.baselines[name]` — so "all proofs green", "nothing owed", and "now taking too long vs banked"
are one-liners. It carries **no reminder state**: reminders cannot observe reminders — which is
what makes an ephemeral checklist's terminal item honest (`when = function(a) return a.owed == 0
and a.failed == 0 end`, due exactly once, when deletion is the only thing left).

## Waiting on an upstream fix — the workaround you must not forget

File the issue upstream, and in the change that adds the workaround, declare the reminder that
retires it. It fires once a release carries the fix, naming what to undo:

```lua
prova.remind("upstream prova#8", { tags = { "upstream" }, requires = { "network" },
  when = function()
    local function gh(p)   -- GITHUB_TOKEN, when set, lifts the 60/hour anonymous limit
      local tok = os.getenv("GITHUB_TOKEN")
      local r = http.get("https://api.github.com/repos/" .. p, { headers = tok and { Authorization = "Bearer " .. tok } or {} })
      if r.status ~= 200 then error("GitHub answered " .. r.status .. " for " .. p) end
      return r:json()
    end
    local issue = gh("prova-rs/prova/issues/8")
    if issue.state ~= "closed" then return false end
    if issue.state_reason == "not_planned" then return "closed as not planned: keep it" end
    local rel = gh("prova-rs/prova/releases/latest")   -- closed is merged; released is usable
    return rel.published_at > issue.closed_at and ("fixed in " .. rel.tag_name)
  end,
}, "drop the backfill text filter, bump prova to the release named, delete this reminder")
```

prova's own releases comment on each issue they fix. One-shot: DUE until you act and delete it. `prova reminders --tags upstream` lists every bandage you
hold. (Draw-down policies over `account.specs`: `prova learn backlog`.)

## Reading the account

Conditions evaluate during **runs** and land in the run record; the query verbs execute nothing.
`prova reminders` works **before and after** a run: it collects the *declared* reminders (loading
the suite, like `--list`, executing nothing) and overlays the state the last run recorded — DUE
first (with why and instruction), then WATCHING, then `—` for any no run has evaluated yet, with a
prompt to run for live status. It exits non-zero when any is due — one exit-code answer for a
pipeline. `--due` / `--watching` narrow the report to one state (mutually exclusive; the narrowed
report answers only for what it lists, so `--watching` stays exit 0 even while something else is
due), and the one selector grammar narrows here like every lane: `-k` over name and declaring
file, `--node` the exact name, `--tags` the reminder's tags, `!` excludes — composing with the
state filters (`prova reminders --due -k deps`). So "what reminders exist?" never requires a run.
DUE reminders also join `prova owed` (an arriving agent asks one question), and `prova evidence`
carries the counts. Cadence is run cadence: prova is a runner, not a daemon — "whenever the world
moves" means *at every evaluation*, so give CI a scheduled run if you want the wall clock.
Filtered runs (`-k`, `--promises`, `--falsify`) do not re-evaluate — a partial account would fire
ledger conditions early — and carry the previous rows forward.

See also: `prova learn backlog` (capture lane) · `prova learn evidence` (where due ones surface)
