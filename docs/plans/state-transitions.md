# State transitions: proving how a file changes, not only what it ends as

Status: agreed in review (H, L), building. The review's answers are folded in below; "Settled in review" lists them.

## The gap

Every assertion prova has today is a point in time: read the value, compare it. `prova.retry` waits
for one condition to hold. Neither can say what a system did on the way: a controller that writes
`Pending`, then `Running`, then `Ready` to a status file, or a node agent that rewrites its config
three times as it joins. A system that jumps straight to the last state, or passes through a state it
must never be in, or goes backwards, passes a point-in-time proof that reads only the end.

## The shape

One primitive: **watch a source, and judge the sequence of states it shows** against the order the
proof expects, invariants that hold at every state, and a bound by which it settles.

```lua
local w = watch.file(t, "/var/lib/node/status.json", {
  read = function(bytes) return json.decode(bytes).phase end,  -- the state (watch.absent while absent)
  every = "50ms",                                              -- how often it is sampled
})
start_the_node()                                               -- drive the system
w:transitions(t, {
  expect = { watch.absent, "Pending", "Running", "Ready" },    -- in this order, each seen
  invariant = function(state, bytes) return json.decode(bytes).node ~= nil end,
  settles = "Ready", within = "60s",                           -- the end, and its bound
})
```

- `watch.file(t, path, opts)` starts sampling at once, before the proof drives anything, so the
  first state is the one before the change. It is scoped to `t` and stops with it.
- `watch.source(t, fn, opts)` is the same over any reader: a function returning the bytes (or nil),
  so a file on a held machine is `function() return shell.run({ "ssh", host, "cat", path }).stdout end`,
  and a Kubernetes object is a `kubectl get -o json`.
- `read` projects bytes to the state being judged. A sample whose projection equals the last one is
  the same state (no transition); consecutive duplicates collapse.
- `w:transitions(t, spec)` waits until the source shows `settles` or `within` passes, then judges the
  whole sequence it saw. `w:states()` returns that sequence for a proof's own asserts.

## The verdict

The judgement is a pure kernel over the observed sequence (house rule 1), so every outcome is a named
state, unit-tested without a clock or a file:

| Outcome | When | Says |
|---|---|---|
| **settled** | every `expect` state seen, in order; every invariant held; `settles` reached within the bound | green |
| **out of order** | a state seen before one `expect` puts ahead of it | the two states and the sequence |
| **forbidden** | a state `forbid` lists (states `expect` doesn't list are otherwise allowed) | the state and when |
| **invariant broken** | `invariant` false or raising at any observed state | the state, its bytes and the reason |
| **not settled** | the bound passed before `settles` | the last state and the sequence so far |
| **did not hold** | with `holds`, the settled state left within it | the state it left for, and when |
| **not observed** | an `expect` state never seen, but a later one was | the measured gap around it, and how many reads in it answered nothing: the system may have skipped it, or passed through it between samples |

The last is the honest answer polling can give. A missed state is red (the proof asked to see it and
did not), but it is named as *unclear*, never as "the system skipped it", because sampling cannot tell
the two apart. The fix is the proof's: sample faster, or watch a source that keeps history (an event
log, `kubectl get --watch`), not a looser assertion.

## Sampling, and why not file events first

Polling works the same for a local file, a file on a held machine over ssh, and any reader, which is
the case that asked for this (files Kubernetes writes on a node). File-system events (inotify, FSEvents) see every
write to a local file, but not a remote one, and they coalesce under load too, so they narrow the
unclear case without removing it. Phase 1 is polling for every source. Phase 2, if a proof needs it, is
an event-backed `watch.file` for local paths, with the same kernel and the same verdicts.

## Bounds (house rule 4)

`within` bounds the whole watch; each read is bounded by its own timeout, shorter than `within`, and
a read that times out is a sample that saw nothing, said in the sequence. A watch never outlives its
test: the test's teardown stops the sampler.

## Proof (to build, red first)

A proof drives a scripted file through `absent → Pending → Running → Ready` and asserts:

1. the right order settles green;
2. the same states out of order (`Running` before `Pending`) fails as out of order;
3. a skipped state (`Pending → Ready`) fails as not observed, naming the interval;
4. a state that breaks the invariant fails, naming the state and its bytes;
5. a file that never reaches `Ready` fails as not settled when the bound passes.

Each is seen red against a mutant of the kernel before it lands.

## Settled in review

- **A `watch` global**, never `fs.watch`: its general form reads ssh and kubectl, so naming it after
  files names it after its narrowest case. `watch.file` is sugar over `watch.source`.
- **Absent is `watch.absent`**, a sentinel like `json.null`: a Lua array cannot hold a leading `nil`,
  so `expect = { watch.absent, "Pending", "Ready" }`.
- **`strict` is gone.** A state `expect` doesn't list is allowed; a state that must never appear goes
  in `forbid = { … }` (or `invariant`), which says why it is wrong.
- **The first sample is taken before `watch.source` returns**, so the state before the change is
  captured, never raced by the drive that follows.
- **An unread sample is no state.** A read that raises (a torn write, a decode error) or outlasts its
  own bound is *unread*: never `absent`, never passed to `invariant`. It widens the gap around it,
  and a state missed beside it is said as unread, not skipped.
- **A gap is measured**: "not observed" names the time between the two samples around it, never
  `every`, since a read over ssh takes longer than the interval.
- **"Not observed" is red, with no way to accept it.** An accept would become the way to quiet a
  flaky watch; the fix is a faster sample or a source that keeps its history.
- **`holds = "5s"`**: once settled, the state is watched that long, and leaving it is its own
  outcome, *did not hold*.

The outcomes, in the order they are judged: **invariant broken**, **forbidden**, **out of order**,
**not observed**, **not settled**, **did not hold**, else **settled**.
