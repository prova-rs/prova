# effect — assert what the step leaves behind, not that it ran

Most vacuous greens are not exotic. They are one of a few shapes, each asserting something a broken
system also produces:

| Shallow: asserts | Passes on | Assert instead |
|---|---|---|
| the step **exited 0** | a step replaced by `exit 0` | what it leaves behind: the file it writes, the row, the address it registers |
| a value is **present** (`count > 0`, `exists`, `never():is_nil()`) | one stray value, or the wrong one | the value itself, compared with where it comes from |
| a value has the right **shape** (`matches("^sha256:%x+$")`) | any value of that shape, a stale one included | equality with the source of truth (the registry's digest, the config's version) |
| the config **names** it | a config nothing reads | the behaviour the config produces |

```lua
-- jq, unit_show and interface_address are this proof's own helpers, not prova's.
-- Shallow: a post-start hook replaced by `exit 0` passes this.
t:expect(unit_show("ExecStartPost"):match("status=(%d+)")):equals("0")

-- The effect: the hook's whole job is writing the node's address into the config.
t:expect(jq(config, ".node.ip")):equals(interface_address("wg0"))
```

Then prove it can fail: declare a `falsified_by` that stubs the step to a no-op (the hook rewritten to
`exit 0`, the writer skipped) and watch the proof go red under `prova tests falsify`. If it stays green,
it was asserting the exit, not the effect. Two sources that must agree (the config and the interface,
the rootfs and the host, the pinned version and the running one) make the strongest assertions,
because neither side can drift alone.

A run keeps which tests have ever failed by their own assertion. One that never has is named after
the summary as `never seen red`, and in `last-run.json` as `never_seen_red`: a note, never a verdict.
A raised error or a file that fails to load is no assertion, so it never counts. On a fresh ledger
(a new home, a CI checkout) the first run adopts the tests it finds and says how many.

See also: `prova learn falsify` (declaring and running the no-op mutation) · `prova learn authoring`
(where proofs are written) · `prova learn pdd` (why green is not evidence)
