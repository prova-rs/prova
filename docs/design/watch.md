# watch — proving how a source changes

A point-in-time assertion reads the end. Some contracts are about the way there: a controller that
must pass through `Pending` before `Running`, a node agent that must never write a config without its
node, a status that must stay `Ready` once it is. `watch` samples a source from before the proof
drives the system and judges the sequence it saw (docs/plans/state-transitions.md).

<!-- claim: watch-judges-the-sequence recorded=2026-12-17 -->
`w:transitions(t, spec)` is green only when every `expect` state was seen in order, no `forbid` state
was seen, the `invariant` held at every state a read answered (absent has nothing to hold over), and `settles` was reached `within` the
bound. Otherwise it is red, by its outcome's name: invariant broken, forbidden, out of order, not
observed, not settled, or did not hold. A state `expect` doesn't list is allowed between them.

<!-- claim: watch-first-sample-before-the-drive recorded=2026-12-17 -->
`watch.source` and `watch.file` read the source once before they return, so the state before the
change is in the sequence and is never raced by the drive that follows.

<!-- claim: watch-unread-is-not-absent recorded=2026-12-17 -->
A read that raises (a torn write, a decode error) or outlasts its bound is unread: no state, never
absent, never passed to the invariant. A state missed beside one is said as unread, not skipped, and
"not observed" names the measured gap around it.

<!-- claim: watch-settled-must-hold recorded=2026-12-17 -->
With `holds`, the settled state is watched that long, and leaving it is the outcome "did not hold".
